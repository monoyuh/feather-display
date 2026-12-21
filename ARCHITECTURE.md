# Feather Architecture

Zero-external-crates Rust display server targeting Wayland-grade compositing.

## Overview

Feather implements a compositor and window manager on Linux with a custom binary
protocol (Feather v1) and a Unix-domain socket API. The server has no external
dependencies — all syscalls are made directly via `extern "C"` bindings.

**Source size:** ~10 KLoC across 13 modules. Zero `Cargo.toml` dependencies.

## Module Map

| Module | Lines | Responsibility |
|---|---|---|
| `lib.rs` | 829 | Compositor, Config, DamageTracker, Rect, Color, FramePacer, FloatingWm |
| `server.rs` | 1391 | ClientSession, Unix-listener event loop, protocol decode/encode routing |
| `client_protocol.rs` | 942 | Feather v1 wire format: encode/decode, bounds |
| `kms_output.rs` | 2193 | Direct-mode DRM/KMS primary plane output, page-flip |
| `fbdev.rs` | 425 | Legacy `/dev/fb0` mmap output, synchronous page-flip |
| `surface_buffers.rs` | 364 | Typed pixel buffer store with byte/slot budgets |
| `native_epoll.rs` | 487 | Architecture-specific `epoll` wrapper, no `libc` |
| `native_fd.rs` | 831 | `SCM_RIGHTS` framed `UnixStream` send/recv with bounded FD transfer |
| `evdev.rs` | 408 | `/dev/input/*` eventfd → input queue |
| `input_queue.rs` | 339 | Lock-free input frame buffer |
| `wm.rs` | 542 | Floating window manager: stacking, resize, title bar |
| `main.rs` | 478 | CLI dispatch: `--serve`, `--serve-kms`, `--serve-headless` |
| `gbm_buffer.rs` | 659 | DMA-BUF import → `GbmBuffer` (unused when KMS is direct-mode) |

## Output Backends

Feather selects a display backend at startup via `--serve` or `--serve-kms`:

1. **KMS** (`kms_output.rs`): `--serve-kms` opens `/dev/dri/card0` as DRM master,
   acquires the primary plane, and presents frames via atomic page-flip.
2. **FBDEV** (`fbdev.rs`): `--serve` mmaps `/dev/fb0` and writes a new frame each
   cycle (synchronous, no page-flip).
3. **Headless** (inline in `server.rs`): discards every frame; useful for protocol
   development without hardware.

Bare invocation runs `OutputBackend::auto_select()` which checks `/dev/dri/card0`
then `/dev/fb0` and prints an error if neither exists.

## DRM/KMS Init Path (kms_output.rs)

1. Open `/dev/dri/card0` → `OwnedFd`.
2. `DRM_IOCTL_GET_VERSION` to verify kernel version ≥ 3.1.0.
3. `DRM_IOCTL_SET_MASTER` (or rely on already-held master).
4. Query connectors: `DRM_IOCTL_CONNECTOR_GET_INFO`, then `DRM_IOCTL_GET_ENCODER`
   for each connector. Select the first enabled connector with a matching encoder.
5. Query CRTC via `DRM_IOCTL_GET_CRTC` on the encoder. Set mode via
   `DRM_IOCTL_MODESET_ATTR` (or `DRM_IOCTL_MODE_SETCRTC`).
6. Query plane via `DRM_IOCTL_GET_PLANE_INFO`: select the first primary plane.
7. Query atomic properties via `DRM_IOCTL_GET_OBJECT_PROPERTY`. Build
   `AtomicPlaneProperties` for fb_id, crtc_id, zpos, and any alpha/blend fields.
8. Create two XRGB8888 dumb buffers: `DRM_IOCTL_MODE_CREATE_DUMB` → mmap →
   `DRM_IOCTL_MODE_CREATEFB` for each. Swap between front/back (double-buffer).
9. `enable_atomic_client_capability()` acquires `DRM_CLIENT_CAP_STABLE_TIMINGS`,
   permitting custom framebuffers in the atomic plane commit.
10. `atomic_plane_commit()` — for each active output, builds a
    `drm_mode_atomic_apply` ioctl with a `drmModePropertyBlob` (optional) and
    a single-plane or two-plane atomic commit, then calls `poll()` for vblank.

**Direct scanout** (`commit_fullscreen_direct_scanout`): when the server receives
a `DirectScanout` request, it imports a DMA-BUF via
`DRM_IOCTL_PRIME_FD_TO_HANDLE`, creates a single-plane framebuffer, and performs
one atomic commit that skips the compositor entirely. The DMA-BUF planes arrive
as `(fd, stride, offset, modifier)` tuples through `native_fd` SCM_RIGHTS — the
server borrows the FDs via `AsFd`, writes them into a `Default::default()`-filled
stack array `[DirectPlaneLayout; MAX_FRAMEBUFFER_PLANES]`, then drops them after
the ioctl returns.

**Safety:** the KMS path is never run in the CI/test harness; it requires DRM master
and an actual CRTC. The server does not manage VT switches or hotplug recovery.

## Damage Tracking

`DamageTracker` maintains a vector of merged damage rectangles clipped to the
display bounds:

- `mark_full()` sets `full = true`, clears the vector, and short-circuits all
  subsequent `add()` calls.
- `add(rect)` clips the rect to the display bounds, then iterates over the
  existing rectangles, unioning with any that touch or overlap, and inserting the
  merged result. The vector is capped at `max_damage_rects`; when the limit is
  reached the tracker flips to the `full` flag.

## Compositor Pipeline

`Compositor::new(config, background)` allocates:

- `pixels: Vec<Color>` — the full-frame buffer, one `Color` per pixel.
- `layers: Vec<Layer>` — up to `MAX_LAYERS` solid-color or surface-backed layers.
- `damage: DamageTracker` — per-frame dirty regions.

Each cycle:

1. `rendered_damage` is cleared (uses `swap` with a fresh empty vec to keep capacity).
2. Compositor iterates layers bottom-to-top. For each layer it clips the layer rect
   against its union with damage, then calls `render_inner()` (blend, solid-fill,
   or surface-copy via `SurfaceBuffer`).
3. `damage.mark_full()` after every present cycle.
4. The compositor uses `std::mem::swap` for buffer reuse — no per-frame allocation.

## Layer Stack

Layers are identified by `u64` id. `upsert_layer(id, rect, color)` creates or
updates a layer; `remove_layer(id)` deletes it. Layers are sorted bottom-to-top
during render (index 0 = bottom). The window manager (`wm.rs`) manages a stack of
`FloatingWindow` objects that translate client rectangles into layer updates.

## Feather v1 Protocol

Every message: 12-byte header (`FTHR` + version + type + reserved + length) then
payload.

| Message Type | Direction | Payload |
|---|---|---|
| 1. Set Solid Layer | Client → Server | `u64 id`, `u32 x/y/width/height`, `[u8; 4]` RGBA |
| 2. Remove Layer | Client → Server | `u64 id` |
| 3. Request Frame | Client → Server | (none) |
| 4. Flush | Client → Server | (none) |
| 5. Begin Surface | Client → Server | `u64 id`, `u32 format/x/y/width/height` |
| 6. Surface Chunk | Client → Server | `u64 id`, `u32 offset`, `bytes[1..16 KiB]` |
| 7. Commit Surface | Client → Server | `u64 id` |
| 8. Direct Scanout | Client → Server | `u32 width/height/format`, `u32 plane_count`, `plane[stride/offset/modifier]...` |

**Max payload:** 16 KiB (MAX_CHUNK_LENGTH). **Max frame:** 16,420 bytes.

## FD Transport (native_fd.rs)

When a client sends a `DirectScanout` request, the server also transfers the
DMA-BUF file descriptors via `sendmsg`/`recvmsg` with `SCM_RIGHTS` over the same
Unix socket. Each frame carries up to 4 FDs.

- `send_with_fds(stream, payload, fds)` — packs a 12-byte header, copies the
  payload, attaches `CMSGHDR` descriptors, calls `sendmsg`.
- `recv_with_fds(stream)` — reads the 12-byte header, then up to `MAX_PAYLOAD_LEN`
  bytes of payload. Calls `recvmsg`, parses `cmsghdr` to extract `SCM_RIGHTS` FDs.
- Ownership: `Vec<OwnedFd>` owns the descriptors; `BorrowedFd` borrows them for
  the ioctl call. `OwnedFd` closes only when dropped.

## Surface Buffer Store (surface_buffers.rs)

Clients upload RGBA8 surfaces via the Begin/Chunk/Commit protocol sequence. The
store maintains a bounded pool of `SurfaceBuffer` slots:

- Each slot has a `BufferHandle` (slot index + generation counter).
- Byte budget: total logical bytes ≤ `MAX_OUTPUT_MEMORY_BYTES` (24 MiB).
- Slot budget: live buffer count ≤ `max_buffers`. Removed slots are reused
  until their generation wraps (u64 overflow).

## Event Loop (server.rs)

The server uses `native_epoll` for I/O multiplexing:

1. Creates epoll fd with `EPOLL_CLOEXEC`.
2. Registers the Unix listener (token 0), then each client socket (tokens 1..N).
3. `epoll_wait()` with a configurable timeout; the server also calls the pacer's
   `wait_duration()` to bound the sleep between frames.
4. For each ready fd:
   - Listener fd → `accept()` → new `ClientSession`.
   - Client fd → `native_fd::recv_with_fds()` → parse header → `decode()` → dispatch
     to `ClientSession` (damage tracking, surface upload, frame request).
5. After processing all clients: pacer checks `wait_duration()` and sleeps if
   not yet time for the next frame.
6. When it's time: run the compositor over all damaged layers, present via the
   output backend's `present_*` method, then reset damage.

**Shutdown:** a `SIGINT`/`SIGTERM` handler sets `SHUTDOWN = true`. The server
processes pending messages, then exits cleanly.

## Memory Budgets

| Constant | Value | Meaning |
|---|---|---|
| `MAX_FRAME_PIXELS` | 6,291,456 | Max resolution: 2560×2400 |
| `MAX_OUTPUT_MEMORY_BYTES` | 24 MiB | Per-output pixel budget |
| `MAX_TOTAL_PIXEL_MEMORY_BYTES` | 48 MiB | Total across all outputs |
| `MAX_LAYERS` | 256 | Max layer count per output |
| `MAX_DAMAGE_RECTS` | 128 | Max damage rects before full-restore |
| `MAX_CLIENTS` | 16 | Max simultaneous clients |
| `MAX_REQUESTS_PER_CLIENT_PER_FRAME` | 8 | Per-client request limit |
| `MAX_DMABUF_PLANES` | 4 | Max DMA-BUF planes in a scanout |
| `MAX_CHUNK_LENGTH` | 16 KiB | Max surface chunk size |
| `MAX_PAYLOAD_LEN` | 16 KiB | Max per-frame payload |

## Runtime Allocation Profile

**Zero-heap per-frame:** the main loop allocates nothing. Compositor uses `Vec::swap`
for damage buffer reuse. Scanout planes use `Default::default()` stack arrays.
Encode/decode uses pre-sized `Vec<u8>` from the heap but the sizes are bounded
and allocated once per frame (not per-request).

**Dominant allocation:** the `pixels: Vec<Color>` frame buffer — 4 bytes per pixel.
For a 1920×1080 display this is ~8 MiB; for 4K (3840×2160) it is ~32 MiB. This
is a one-time allocation at compositor creation, not per-frame.

**Static analysis confirmed:** idle RSS (without running the server) is dominated
by the frame buffer. Pixel buffer management is allocation-free at runtime.

## Testing

The test harness (`cargo test --lib`) exercises:
- Compositor damage merging, layer management, and rendering
- Protocol encode/decode round-trip (including chunked surface upload)
- FD transport bounds (MAX_FRAMEBUFFER_PLANES, plane/fd count mismatch)
- Client session lifecycle: damage tracking, upload, disconnect
- Surface buffer store budgets: byte limit, slot limit, handle expiry
- Window manager: stacking, resize, title bar
- Direct scanout rejection (zero FDs, mismatched counts, invalid modifiers)
- Server socket path generation and shutdown signal handling

The server binary and hardware paths (`/dev/dri/*`, `/dev/fb0`, `/dev/input/*`)
are never accessed during tests.
