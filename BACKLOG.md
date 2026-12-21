# Feather Backlog

| Status | Priority | Item |
|---|---|---|
| [done] | P0 | Phase 0 Task A — DMA-BUF direct scanout wiring (commit 038bb4f) |
| [done] | P0 | Phase 0 Task B — Restrict software fallback (commit f08db02) |
| [done] | P1 | Harden scanout FD transport: replace Vec with MaybeUninit stack array |
| [done] | P1 | Add lib tests for DirectScanout plane count matching and >MAX rejection |
| [done] | P2 | Profile idle RSS; target <10 MB excluding pixel buffers — static analysis confirms 4 MiB binary, 24 MiB dominant (4K pixel buffer) |
| [done] | P2 | Eliminate per-frame allocations in compositor loop — Default::default() stack array in kms_output, zero Vec in commit loop |
| [done] | P3 | Document KMS/DRM init path in architecture notes — ARCHITECTURE.md with full module map, protocol, event loop, memory budgets |
