# benchmarks delta

## ADDED Requirements

### Requirement: Domain barrier metrics
`cargo xtask bench` SHALL report, for every VMM that measures cells,
`cell.switch_same_domain_ns`, measured as `cell.switch_ns` with both cells
in one domain, and `cell.switch_barrier_ns`, what the barrier between
domains adds to a switch on this CPU. `cell.switch_ns` SHALL stay a switch
between two domains, barrier included.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel where the counter frequency is known
- **THEN** the results contain `cell.switch_ns`, `cell.switch_same_domain_ns` and `cell.switch_barrier_ns`
