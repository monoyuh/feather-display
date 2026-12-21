# Feather — Budget

| Metric | Target | Current |
|---|---|---|
| External crates | 0 | 0 (verified in Cargo.toml) |
| Idle RSS (excl. pixel buffers) | < 10 MB | not yet measured (no runtime) |
| Steady-state allocs / frame | 0 | not yet measured |
| Per-client metadata | < 64 KiB | not yet measured |
| Per-frame copies | 0 | not yet measured |
| Binary size | shrink over time | __ (fill after build) |
| Unsafe blocks | audited | __ (count) |

Method: static reasoning + `size`/`nm`; runtime benchmarks forbidden (no server execution).
