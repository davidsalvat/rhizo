# benchmarks (delta)

## ADDED Requirements

### Requirement: Figures with two levels
For a metric whose boots sit on one of two levels for a shown reason outside
the kernel, the results SHALL hold what each boot read, and the gate and its
baselines SHALL use the lowest boot. Each such metric SHALL be named with its
reason in `bench/README.md`. The gate SHALL print what every boot read and
how many are over the limit.

#### Scenario: Some boots on the upper level
- **WHEN** two of the three boots of `chat.turn_us` read 1.7 ms and one 0.3 ms, with a limit of 0.6 ms
- **THEN** the gate passes and prints that 2 of 3 boots are over the limit

#### Scenario: A loss in every boot
- **WHEN** every boot of `chat.turn_us` is 1 ms slower than its baseline of 0.3 ms
- **THEN** the gate fails naming the metric

#### Scenario: Most boots slow twice in a row
- **WHEN** most boots of such a metric are over the limit in two finished runs in a row on main on one runner class
- **THEN** the timing-gate issue gets a comment naming the metric and both runs, though the gate passed

#### Scenario: Any other metric
- **WHEN** a metric is not named so
- **THEN** its gate compares the median of its boots
