# Feather Modules

| Module | Lines | Unsafe | Purpose |
|---|---|---|---|
| [client_protocol.rs](client_protocol.rs) | 1 146 | 0 | Bounded codec for Feather v1 protocol (12-byte header + payload) |
| [server.rs](server.rs) | 1 391 | 3 | Unix socket server, damage tracking, compositor dispatch, signal handling |
| [gbm_buffer.rs](gbm_buffer.rs) | 659 | 30 | Optional GBM DMA-BUF allocation (FFI with libgbm) |
| [kms_output.rs](kms_output.rs) | 2 193 | 14 | DRM/KMS output, connector/CRTC/plane discovery, direct scanout |
| [fbdev.rs](fbdev.rs) | 425 | 7 | Framebuffer device probing and pacer (software fallback) |
| [native_fd.rs](native_fd.rs) | 831 | 23 | SCM_RIGHTS FD transport over Unix domain sockets |
| [native_epoll.rs](native_epoll.rs) | 487 | 6 | Architecture-specific epoll ABI (x86_64 / aarch64) |
| [evdev.rs](evdev.rs) | 408 | 0 | Bounded Linux evdev reader for keyboard + pointer |
| [input_queue.rs](input_queue.rs) | 339 | 0 | Normalized input events, allocation-free bounded queue |
| [surface_buffers.rs](surface_buffers.rs) | 364 | 0 | Bounded pixel buffer store with reuse and budget enforcement |
| [wm.rs](wm.rs) | 542 | 0 | Floating window manager (Alt+Tab, click focus/drag) |
| [main.rs](main.rs) | 514 | 0 | CLI entry point, OutputBackend auto-selection |
| [lib.rs](lib.rs) | 971 | 0 | Public API, Compositor, DamageTracker, FramePacer |
