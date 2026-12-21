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
| [done] | P4 | Fill BUDGET.md with release binary metrics (679 552 B, 83 unsafe, frame buffer heap analysis) |
| [done] | P4 | Add per-module READMEs (src/README.md module table) |
| [done] | P5 | Audit all 83 unsafe blocks — UNSAFE_AUDIT.md, zero UB found |
| [done] | P5 | Fix failing tests: direct scanout plane_count offset, out-of-bounds layer, limit exhaustion (99 tests all passing) |
| [done] | P3 | Add lib tests for protocol decode edge cases (truncated headers, trailing bytes, modifier round-trips, max payload, plane/fd mismatch) |
| [done] | P3 | Add lib tests for compositor damage tracking (clipping, out-of-bounds, limit exhaustion, layer clear, duplicate IDs) |
| [done] | P3 | Add lib tests for backend selection (auto_select error messages, default_socket_path, OutputBackend variants) |
| [done] | P7.1 | Eliminate remaining per-frame Vec allocations in client_protocol.rs — vec![0; length], Vec::with_capacity (commit 037c949) |
| [done] | P8  | Optimize paint_region hot path — slice fills for background, index-based surface iteration, fix render_with_surfaces test call 
| [done] | P8.3 | Non-surface layer: replace nested x/y loops with single y + x-range index iteration (commit 0ef9543)
| [done] | P9  | Solid layer partial damage regression test — paint_region index iteration, damage merge, background-fill-before-blend (commit 58c9e81)
| [done] | P10 | Opaque solid-layer slice-fill in paint_region — .fill() for a==255, blend_over for semi-transparent (commit 1aa598f)
| [done] | P11 | Inline alpha blend in surface pixel loop — eliminate per-pixel Color struct + blend_over call (commit 166620d)
| [done] | P12 | Inline semi-transparent solid layer blend — precompute source-side multiply outside loops, remove unused Color::blend_over (commit 68251f3)
| [done] | P13 | Scan damage tracker from end to reduce merge iterations (commit 67b31c2)
| [done] | P14 | Bind connection reference in event loop inner loop (commit 929fad3)
| [done] | P16 | Skip fully-transparent layers and hoist buffer.pixels() out of pixel loops (commit 3f47970)
| [done] | P17 | DamageTracker::add — replace Vec with fixed-capacity stack array |
| [done] | P17 | DamageTracker::add — merge overlapping rects only when their bounding box is no larger than separate damage |
| [done] | P18 | FrameReport — borrow fixed damage storage directly without a per-frame copy |
| [done] | P19 | Compositor::render_inner — return early when no damage is pending |
| [done] | P20 | Skip transparent solid layers before damage intersection work |
| [done] | P21 | FrameReport — retire rendered damage only when the next change arrives |
| [done] | P22 | DamageTracker::add — return immediately when existing damage covers the new rectangle |
