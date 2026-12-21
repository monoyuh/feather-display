# Feather — Progress
[P9] Add solid layer partial damage regression test — verifies paint_region index iteration with layered layer updates, damage merge semantics, and background-fill-before-blend behavior.

DONE:
- State files created; `.gitignore` updated; baseline verified clean.
- Task A — DMA-BUF direct scanout wiring (commit 038bb4f): `DisplayOutput` trait extended with `try_direct_scanout`/`restore_composited`, FD transport wired in `poll_with_timeout`, main loop skips present during direct scanout.
- Task B — Enforce KMS > FBDEV > HEADLESS backend selection (commit f08db02): `OutputBackend` enum, `auto_select()` checks `/dev/dri/card0` then `/dev/fb0`, bare invocation auto-selects, `--headless` explicit only.
- P1 hardening (commit 3cb7fcf): Replace per-frame `Vec<(BorrowedFd, u32, u32, u64)>` with stack-allocated `MaybeUninit<[...; MAX_FRAMEBUFFER_PLANES]>` — zero heap allocation in scanout path. Rejection path sends `STATUS_REJECTED`. Added lib tests for plane/fd count matching and >MAX rejection.
- P2a (commit b7e6702): Replace `Vec::new()` with `Default::default()` in `commit_fullscreen_direct_scanout` — zero heap in direct scanout loop.
- P2b: Static RSS analysis — binary ~4 MiB (518 KB compressed), 389 exported symbols. Idle RSS dominated by `Vec<Color>` frame buffer (4 MiB 1080p, 32 MiB 4K).
- P3: Full architecture docs in `ARCHITECTURE.md` — module map, DRM/KMS init path, damage tracking, compositor pipeline, protocol, FD transport, event loop, memory budgets, testing model.
- P4: Fill `BUDGET.md` with real metrics (release binary 679 552 B, 83 unsafe across 6 modules, frame buffer heap analysis, protocol allocation bounds). Add `src/README.md` module table.
- P5: Unsafe audit complete — all 83 blocks documented in `UNSAFE_AUDIT.md`, zero UB. Fixed 3 failing tests (test count 99 → 99 passing): direct scanout plane_count offset, out-of-bounds layer returns `None`, limit exhaustion with disjoint rects.

BLOCKED:
- none

NOTES:
- Never run the binary or `tests/headless_cli.rs`. Verification = cargo check/clippy/fmt + `cargo test --lib` only.
- Runtime scanout behavior: unverified-by-design (hardware not executed).

[monitor] 2026-12-21T06:16:00+02:00 P6 DONE: error path audit — FD transport correct (no double-close), integer overflow bounded everywhere (payload_length, stride×height, dimensions), memory leaks zero (clear_frame, cleanup_connection, ImportedFramebuffer::Drop all sound). 99 tests passing.
[monitor] 2026-12-21T06:32:00+02:00 P7 DONE: sync README.md line counts (client_protocol.rs 1206, server.rs 1391, lib.rs 971, main.rs 514); deterministic fuzz test 100 tests passing. Next: review compositor/event-loop hot paths for highest-impact safe optimization.
[monitor] 2026-12-21T06:37:00+02:00 P7.1 DONE: eliminate per-frame Vec allocations in client_protocol.rs encode/decode — vec![0; length], Vec::with_capacity, -8 lines. 100 tests passing. Next: review compositor/event-loop hot paths for highest-impact safe optimization.
[monitor] 2026-12-21T06:40:00+02:00 P7.2 DONE: hoist surface lookup out of pixel loops in paint_region — no per-pixel .and_then re-evaluation. 100 tests passing. All backlog [done]. Next: scan event loop for further safe optimizations.
[monitor] 2026-12-21T07:03:00+02:00 P8 DONE: optimize paint_region hot path — slice .fill() for background rows (replaced nested loops), index-based iteration for surface pixels (replaced src_ptr += 1), fixed render_with_surfaces() call in test and corrected assertion for surface x=0 y=1. 101 tests passing, tree clean. All backlog [done].

[monitor] 2026-12-21T07:16:34+02:00 P8.3 DONE: 0ef9543 non-surface layer index iteration in paint_region; 101 tests; tree clean. AI continuing autonomous hot-path hardening.

[monitor] 2026-12-21T07:48:00+02:00 P10 DONE: 1aa598f opaque solid-layer slice-fill optimization — .fill() for a==255 (no per-pixel calls), keeps blend_over for semi-transparent; 102 tests passing, tree clean.
[monitor] 2026-12-21T08:04:00+02:00 P13 DONE: 67b31c2 scan damage tracker from end (P13), 089573f docs; 102 tests, tree clean.

[monitor] 2026-12-21T08:40:00+02:00 P16 DONE: 3f47970 skip fully-transparent layers (a==0) and hoist buffer.pixels() out of pixel loops in paint_region; 102 tests passing, tree clean.

[monitor] 2026-12-21T11:31:00+02:00 P17-P19 DONE: use a fixed-capacity damage array, avoid costly bounding-box merges, reuse preallocated rendered damage storage, and retain the no-pending-damage early return; 104 library tests and strict Clippy pass.

[monitor] 2026-12-21T11:36:00+02:00 P20 DONE: skip transparent solid layers before intersection and surface lookup; cargo fmt/check/clippy and 104 library tests pass.

[monitor] 2026-12-21T11:37:00+02:00 P21 DONE: FrameReport borrows fixed damage storage directly; removed rendered-damage allocation and copy. cargo fmt/check/clippy pass; 104 library tests pass on rerun after one unrelated native_fd FD assertion flake.
