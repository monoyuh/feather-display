# Feather

Feather is a from-scratch Rust Linux display-server prototype with its own
native client protocol. It does not implement a compatibility server or wrap a
compositor framework. The current end-to-end path is a bounded local protocol,
a floating-window policy model and damage compositor, and Linux fbdev plus
opt-in DRM/KMS output.

## Run against a framebuffer

The fbdev probe only reads device mode data and does not write pixels:

```sh
cargo run --release -- --probe-output /dev/fb0
```

Starting the server **takes over and replaces the visible framebuffer**. Run it
only from a TTY or another environment where taking over that output is
intentional:

```sh
cargo run --release -- --serve /dev/fb0
```

For an opt-in relative mouse device, start the floating manager with pointer
focus and title-bar dragging enabled:

```sh
cargo run --release -- --serve-input /dev/input/eventN /dev/fb0
```

The evdev backend reads relative pointer motion, mouse buttons, and keyboard
transitions. Left click focuses and raises a window; hold either Alt key and
press/release Tab to cycle focus through the window stack. Tab without Alt does
nothing. Input is not grabbed, so another session can receive the same events.
The invoking user must have permission to read the selected event device.
Keyboard input currently drives only this WM shortcut; key events are not
delivered to clients.

## Headless testing

For CI, virtual machines, or measuring the server without taking over a display,
run the same compositor and native socket server with a no-op output:

```sh
cargo run --release -- --serve-headless 1280 720 \
  "$XDG_RUNTIME_DIR/feather.sock"
```

This opens no framebuffer or DRM device and discards presented frames; it is
not a visible desktop backend. Use `--client-session` or a persistent
`ClientSession` to exercise native clients while the server is running.
Dimensions are subject to the same compositor and combined pixel-memory caps as
the hardware-backed paths. For a process RSS measurement on Linux, inspect the
running server's `VmRSS` in `/proc/<pid>/status`; the allocation cap is not an
RSS guarantee.

For page-flipped output, explicitly select a DRM card:

```sh
cargo run --release -- --serve-kms /dev/dri/card1
```

KMS can be combined with the same opt-in pointer device:

```sh
cargo run --release -- --serve-kms-input /dev/input/eventN /dev/dri/card1
```

KMS takes DRM master and changes a live CRTC/mode. It uses two bounded
XRGB8888 scanout buffers and waits for each page-flip event. It attempts to
restore the prior CRTC on normal shutdown and Ctrl-C/SIGTERM, but cannot manage
VT ownership, recover from hotplug, or guarantee restoration after forced
termination. Do not start it from an active desktop unless taking over that
display is intended. KMS is never opened by the default command or tests.

The default socket is `$XDG_RUNTIME_DIR/feather.sock`, or `/tmp/feather-UID.sock`
if `XDG_RUNTIME_DIR` is unset. The server creates it with mode `0600`. A
successful request creates or updates a floating solid-color window; updating
an existing window focuses and raises it. Windows are clamped to the output
bounds and capped at 32. Windows and surfaces belong to the client connection
that created them and are removed when that connection closes.

```sh
cargo run --release -- --client-session "$XDG_RUNTIME_DIR/feather.sock" <<'EOF'
set 1 80 80 640 400 48 120 210 255
set 1 240 120 640 400 48 120 210 255
surface 2 80 80 64 64 surface.rgba
remove 1
flush
quit
EOF
```

`--client-session` reads commands from stdin while keeping one socket open; the
windows remain visible until `quit`, EOF, or another disconnect. A native client
should similarly keep its `ClientSession` alive for as long as it owns windows.
For an interactive session, run the command without a heredoc and type commands
into the still-running process.
The one-shot `--client`/`--client-surface` commands and the Rust
`client_request`/`client_upload` helpers close their connections on return, so
their connection-owned windows are transient.

The binary protocol is documented in `src/client_protocol.rs`. It supports
solid-layer updates, removal, frame requests, flushes, and client-owned RGBA8
surfaces. `--client-surface` reads exactly `width * height * 4` bytes of
tightly packed RGBA8 data. `ClientSession` provides persistent `set`, `remove`,
`upload`, frame-request, and flush operations over one connection. Surface
creation is followed by ordered chunks of at most 16 KiB and a commit;
incomplete uploads never become visible. Pixel bytes are charged to the
remaining global pixel-memory budget alongside the compositor frame and output
buffers. Surface buffers are composited directly into the compositor's frame,
without a second full-frame copy.

Each socket message is carried in a bounded `FDR1` envelope (up to 16 KiB of
protocol payload and four optional file descriptors). The server uses epoll for
listener and client readiness and incrementally receives frames; FD-bearing
requests remain unsupported until DMA-BUF routing is integrated.

## Memory and pacing

- The software compositor keeps one 32-bit frame capped at 24 MiB; client
  surface bytes are charged against the shared 48 MiB pixel-memory budget.
- The fbdev mapping is capped at 24 MiB; KMS's two scanout buffers are capped at
  24 MiB combined. The compositor frame, active output buffers, and client
  surfaces together stay within 48 MiB, before process/runtime overhead.
- Window count, render layers, damage rectangles, client connections, and
  protocol frame size are bounded.
- Damage regions are merged and rendered incrementally; excessive damage
  deliberately falls back to one full-frame redraw.
- The frame loop targets 60 Hz and skips missed deadlines rather than building
  a catch-up queue. fbdev vertical-sync waiting is used when supported.

These are allocation limits and scheduling targets, not a guarantee of
sub-70-MB process RSS or measured smoothness on every driver. The fbdev backend
writes directly into active scanout memory: it has no page flipping, so tearing
is possible. KMS provides page-flipped presentation but still needs hardware
testing to establish smoothness.

## Current limits

This is an experimental vertical slice, not yet a complete desktop
replacement. It has no client keyboard-event delivery, text input, GPU
rendering, hardware cursor, full VT/session management, or desktop-shell
integration. The opt-in evdev backend supports relative pointer motion,
buttons, and Alt+Tab WM focus cycling; device discovery and exclusive input
ownership are not implemented. Linux
reported `/dev/fb0` as busy during the read-only probe; no framebuffer writes,
evdev reads, or DRM master takeover were attempted in this development
session, so actual hardware output and page flips remain untested.

## Development

The crate has no third-party dependencies. Run checks with:

```sh
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
```
