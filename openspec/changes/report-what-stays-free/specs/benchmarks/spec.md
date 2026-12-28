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

### Requirement: Suspends timed before exports
The suspends that `cargo xtask bench` times for `cell.suspend_us` and
`cell.suspend_p90_us` SHALL all come before the boot's first export of a
snapshot. The time of the suspend right after that export SHALL be printed
too, without a gate.

#### Scenario: The suspend after an export
- **WHEN** `cargo xtask bench` runs with KVM
- **THEN** `breakdown.suspend.after_export_us` is printed per VMM, and is not gated
