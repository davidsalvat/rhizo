## ADDED Requirements

### Requirement: Timed cell benchmarks run on pull requests
Every pull request that changes code SHALL run the timed cell benchmarks once
with KVM on one VMM (`cargo xtask bench --cells-only`), and SHALL fail when a
figure is not measured. It SHALL NOT compare the times with anything.

#### Scenario: Benchmark that no longer ends
- **WHEN** a pull request makes a benchmark that only timed runs reach panic
- **THEN** the CI run for that pull request fails, naming the figures that were not measured and showing the kernel's output

#### Scenario: Slow runner
- **WHEN** every figure is measured, at any speed
- **THEN** `cargo xtask bench --cells-only` succeeds
