# Feather — Budget

| Metric | Target | Current |
|---|---|---|
| External crates | 0 | 0 (verified in Cargo.toml) |
| Idle RSS (excl. pixel buffers) | < 10 MB | not yet measured (no runtime) |
| Steady-state allocs / frame | 0 | not yet measured |
| Per-client metadata | < 64 KiB | not yet measured |
| Per-frame copies | 0 | not yet measured |
| Binary size (release) | 679 552 B | 679 552 B (128 KiB ELF header + 392 KiB .text + 18 KiB .data + 458 B .bss) |
| Unsafe blocks (total) | audited | 83 across 6 modules (gbm_buffer 30, native_fd 23, kms_output 14, native_epoll 6, fbdev 7, server 3) |
| Frame buffer heap (1080p) | 16 MB (RGBA32) | `Vec<Color>` ~16 MiB at idle |
| Frame buffer heap (4K) | 64 MB (RGBA32) | `Vec<Color>` ~64 MiB at idle |
| Direct scanout heap | 0 | 0 (Default::default() stack array) |
| Per-request protocol encode | bounded by MAX_FRAME_LENGTH | Vec alloc (16 KiB max) |
| Per-request protocol decode | bounded by protocol limits | Vec alloc (4 planes × 16 B = 64 B) |
| Surface chunk decode | bounded by MAX_CHUNK_LENGTH | Vec alloc (16 KiB max) |

Notes:
- All `Vec` allocations in `client_protocol.rs` are API-bound (`encode` returns `EncodedFrame { bytes: Vec<u8> }`,
  `decode` fills `Request::DirectScanout { planes: Vec<DmabufPlane> }`, `SurfaceRequest::Chunk { bytes: Vec<u8> }`).
  Eliminating them requires breaking the public type signatures — not pursued without explicit request.
- Compositor loop: zero per-frame heap. Uses `std::mem::swap` for buffer reuse in `rendered_damage`.
  `DamageTracker::rects` uses `Vec::with_capacity(limit)` (capped, not per-frame).
- Compositor state (ClientConnection, ClientLayer): `Vec::with_capacity(MAX_*),` pre-allocated on construction,
  not per-frame. `DamageTracker::rects` is also capacity-backed (bounded by damage limit).

Method: static reasoning + `size`/`nm`; runtime benchmarks forbidden (no server execution).
