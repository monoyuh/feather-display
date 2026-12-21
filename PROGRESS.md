# Feather — Progress

DONE:
- State files created; `.gitignore` updated; baseline verified clean.
- Task A — DMA-BUF direct scanout wiring (commit 038bb4f): `DisplayOutput` trait extended with `try_direct_scanout`/`restore_composited`, FD transport wired in `poll_with_timeout`, main loop skips present during direct scanout.
- Task B — Enforce KMS > FBDEV > HEADLESS backend selection (commit f08db02): `OutputBackend` enum, `auto_select()` checks `/dev/dri/card0` then `/dev/fb0`, bare invocation auto-selects, `--headless` explicit only.
- P1 hardening (commit 3cb7fcf): Replace per-frame `Vec<(BorrowedFd, u32, u32, u64)>` with stack-allocated `MaybeUninit<[...; MAX_FRAMEBUFFER_PLANES]>` — zero heap allocation in scanout path. Rejection path sends `STATUS_REJECTED`. Added lib tests for plane/fd count matching and >MAX rejection.

NEXT:
- Profile idle RSS targeting <10 MB
- Eliminate per-frame allocations in compositor loop

BLOCKED:
- none

NOTES:
- Never run the binary or `tests/headless_cli.rs`. Verification = cargo check/clippy/fmt + `cargo test --lib` only.
- Runtime scanout behavior: unverified-by-design (hardware not executed).
- `InvalidPlaneCount` error branch in decode is dead code — `validate_payload_length` range check catches >MAX before `decode` reads plane_count.

[monitor] 2026-12-21T05:05:00+02:00 P1 DONE: 3cb7fcf (stack array for scanout FD transport). All checks pass: check+clippy+fmt+test=79. NEXT: profile idle RSS.
