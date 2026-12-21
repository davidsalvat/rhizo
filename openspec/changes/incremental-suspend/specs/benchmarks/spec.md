## MODIFIED Requirements

### Requirement: Suspend and resume metrics
`cargo xtask bench` SHALL report, for a cell with 8 MiB of touched memory,
the time to suspend it (median, and 90th percentile with the first
suspend of the boot included), the time to resume it lazily until it can
run, the time to resume it eagerly, the time to resume it lazily and
touch every page, and the snapshot size in bytes (its heap bytes and the
frames it refers to).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `cell.suspend_us`, `cell.suspend_p90_us`, `cell.resume_us`, `cell.resume_eager_us`, `cell.resume_touch_us` and `cell.snapshot_bytes`, on both architectures

## ADDED Requirements

### Requirement: Incremental suspend metrics
`cargo xtask bench` SHALL report, for an agent holding 8 MiB that is
suspended, resumed and sent one request, the time of its second suspend
(`cell.suspend_diff_us`) and that snapshot's diff size
(`cell.suspend_diff_bytes`, deterministic: its heap bytes plus the bytes
of the pages it copied), on both architectures.

#### Scenario: Diff size deterministic
- **WHEN** `cargo xtask bench` runs twice on the same commit and architecture
- **THEN** `cell.suspend_diff_bytes` is the same both times, below 64 KiB
