## MODIFIED Requirements

### Requirement: Dynamic linking metrics
`cargo xtask bench` SHALL report, for every VMM that measures cells, the
time to start the dynamically linked `hello` from the cell's files and run
it to its exit (`workload.dynamic_run_us`), and the time for the same
program forked from a template frozen once its interpreter has started it
(`workload.dynamic_template_us`), to compare with a static `hello`
(`cell.run_us`). The start SHALL also be counted in instructions on both
architectures, with its file pages kept by an earlier run.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `workload.dynamic_run_us` and `workload.dynamic_template_us` for guest `rhizo`

#### Scenario: Counted
- **WHEN** `cargo xtask bench --icount-only` runs on either architecture
- **THEN** the results contain `workload.dynamic_run_insns`
