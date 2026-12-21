# Spec Delta

## ADDED Requirements

### Requirement: Process metrics
`cargo xtask bench` SHALL report `proc.fork_us` (a 50 MiB process forks
and its child's end is waited for), `proc.spawn_us` (`posix_spawn` of a
static program to its `wait4`) and, where `bash` is packed,
`proc.shell_us` (`bash -c 'true | true'`), as robust cell figures; cells
that do not make processes SHALL run no new code.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel
- **THEN** the results contain `proc.fork_us` and `proc.spawn_us`, and `proc.shell_us` where `bash` is packed

#### Scenario: Nothing else slower
- **WHEN** the results of a kernel with processes are compared with the baseline before this change
- **THEN** every gated metric and instruction count is within its threshold
