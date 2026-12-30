# benchmarks

## ADDED Requirements

### Requirement: Bun workload metrics
With `RHIZO_BUN` set on x86_64, `cargo xtask bench` SHALL report, for
`cells/node/demo.js` compiled by Bun, its time to answer from a cold start
and from a warm template, the memory of one warm cell and that of ten copies
that have answered. The Node.js kernel SHALL report the same two sizes.
What is not packed SHALL be listed as skipped with the reason.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench --workload bun` runs with `RHIZO_BUN` set
- **THEN** the results contain `workload.bun_cold_us`, `workload.bun_warm_us`, `workload.bun_cell_bytes` and `workload.bun_copies_bytes` for guest `rhizo`, and no other workload's

#### Scenario: Not asked for
- **WHEN** `cargo xtask bench` runs without `RHIZO_BUN`
- **THEN** `workload.bun_*` is listed as skipped with the reason
