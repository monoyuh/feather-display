# Feather — Progress

DONE:
- State files created; `.gitignore` updated; baseline verified clean.
- Task A — DMA-BUF direct scanout wiring (commit 038bb4f): `DisplayOutput` trait extended with `try_direct_scanout`/`restore_composited`, FD transport wired in `poll_with_timeout`, main loop skips present during direct scanout.
- Task B — Enforce KMS > FBDEV > HEADLESS backend selection (commit f08db02): `OutputBackend` enum, `auto_select()` checks `/dev/dri/card0` then `/dev/fb0`, bare invocation auto-selects, `--headless` explicit only.

NEXT:
- Harden scanout FD transport: audit error paths for double-close (fd.as_fd() vs OwnedFd drop).

BLOCKED:
- none

NOTES:
- Never run the binary or `tests/headless_cli.rs`. Verification = cargo check/clippy/fmt + `cargo test --lib` only.
- Runtime scanout behavior: unverified-by-design (hardware not executed).

[monitor] 2026-12-21T05:00:00+02:00 Task B DONE: f08db02 (output: enforce KMS>FBDEV>HEADLESS). All checks pass: check+clippy+fmt+test=77. NEXT: scanout FD transport audit.
