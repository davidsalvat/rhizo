# Spec delta: benchmarks (bound-request-looks)

## ADDED Requirements

### Requirement: Host wait metric
The 4-vCPU `bench-cell` boot of `cargo xtask bench` SHALL report
`cell.host_wait_us`: the 99th percentile of the times a host operation waits
for a spinning cell that another CPU runs, over 1000 operations made from the
run's stop condition, while two cells ask for channels without end.

#### Scenario: Metric present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `cell.host_wait_us`
