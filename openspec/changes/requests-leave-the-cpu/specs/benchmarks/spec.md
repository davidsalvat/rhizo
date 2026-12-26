# Spec delta: benchmarks (requests-leave-the-cpu)

## ADDED Requirements

### Requirement: Cells' wait under requests
The control benchmark SHALL report the longest time a cell that computes went
without a CPU while requests are always on their way: `control.busy_host_wait_us`
with the operator's, which the server does not limit, and
`control.busy_scope_wait_us` with those of a scope the cell is outside of.
Each SHALL be the median of at least five rounds of a second, reported without
a gate.

#### Scenario: Benchmark run
- **WHEN** `cargo xtask bench` runs the control benchmark
- **THEN** it reports both times for each VMM
