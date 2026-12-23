## ADDED Requirements

### Requirement: Memory kept by a busy VM
`cargo xtask bench` SHALL report `density.busy_backed_bytes` per VMM that
offers page reporting: the VMM process's proportional set size after
1,000 idle forks have ended while a cell keeps allocating and freeing
8 MiB every 50 ms for 10 s. It SHALL also print, without a gate, the
blocks reported and the blocks reported a second time.

#### Scenario: A VM that never goes quiet
- **WHEN** the metric is measured with KVM
- **THEN** it is printed per VMM with the two counts beside it
