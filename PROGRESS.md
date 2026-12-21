# Feather — Progress

DONE:
- State files created; `.gitignore` updated; baseline verified clean.
- Task A — DMA-BUF direct scanout wiring (commit 038bb4f): `DisplayOutput` trait extended with `try_direct_scanout`/`restore_composited`, FD transport wired in `poll_with_timeout`, main loop skips present during direct scanout.
- Task B — Enforce KMS > FBDEV > HEADLESS backend selection (commit f08db02): `OutputBackend` enum, `auto_select()` checks `/dev/dri/card0` then `/dev/fb0`, bare invocation auto-selects, `--headless` explicit only.
- P1 hardening (commit 3cb7fcf): Replace per-frame `Vec<(BorrowedFd, u32, u32, u64)>` with stack-allocated `MaybeUninit<[...; MAX_FRAMEBUFFER_PLANES]>` — zero heap allocation in scanout path. Rejection path sends `STATUS_REJECTED`. Added lib tests for plane/fd count matching and >MAX rejection.
- P2a (commit b7e6702): Replace `Vec::new()` with `Default::default()` in `commit_fullscreen_direct_scanout` — zero heap in direct scanout loop.
- P2b: Static RSS analysis — binary ~4 MiB (518 KB compressed), 389 exported symbols. Idle RSS dominated by `Vec<Color>` frame buffer (4 MiB 1080p, 32 MiB 4K).
- P3: Full architecture docs in `ARCHITECTURE.md` — module map, DRM/KMS init path, damage tracking, compositor pipeline, protocol, FD transport, event loop, memory budgets, testing model.
- P4: Fill `BUDGET.md` with real metrics (release binary 679 552 B, 83 unsafe across 6 modules, frame buffer heap analysis, protocol allocation bounds). Add `src/README.md` module table.

BLOCKED:
- none

NOTES:
- Never run the binary or `tests/headless_cli.rs`. Verification = cargo check/clippy/fmt + `cargo test --lib` only.
- Runtime scanout behavior: unverified-by-design (hardware not executed).
- `InvalidPlaneCount` error branch in decode is dead code — `validate_payload_length` range check catches >MAX before `decode` reads plane_count.

[monitor] 2026-12-21T05:19:00+02:00 P2+P3 DONE: b7e6702 + ARCHITECTURE.md. All checks pass: check+clippy+fmt+test=79. NEXT: profile idle RSS under real run.
