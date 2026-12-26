## MODIFIED Requirements

### Requirement: AArch64 instruction gate in CI
Every full CI run (spec `developer-feedback`) SHALL count the AArch64 kernel's benchmarks in retired instructions under QEMU with
`-icount` (`cargo xtask bench --icount-only`) on a GitHub-hosted ARM64
runner, and SHALL fail when a gated count is worse than its baseline in
the `ci-arm` environment by more than the instructions threshold. The
results SHALL be published under annotation titles distinct from the
x86_64 job's.

#### Scenario: AArch64-only regression
- **WHEN** a pull request adds more than 2 % of instructions to a gated operation on AArch64 only
- **THEN** the AArch64 instruction-count CI job fails naming the `qemu-virt-icount` metric

#### Scenario: Same operations on both architectures
- **WHEN** the AArch64 kernel runs under `-icount` with performance counters in the guest
- **THEN** the results hold the fork benchmarks too, counted with the clock where no counter pass covers them

### Requirement: Full benchmark gate on main
Pushes to main, and a nightly scheduled run, SHALL run every benchmark
with the full gate in the `ci` environment: timings, and the metrics that
have no instruction count. A push SHALL NOT stop a run that started: it
waits for its end, and the newest one waiting runs next.

#### Scenario: Timing regression
- **WHEN** a change merged into main makes a timing metric worse than its `ci` threshold
- **THEN** the benchmark run on main fails naming the metric
