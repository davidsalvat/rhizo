# benchmarks (delta)

## ADDED Requirements

### Requirement: Baselines left behind are told
The benchmark gate SHALL print one line for each gated metric that reads under
half its baseline, or over twice where higher is better, without failing for
it. On an unknown runner class it SHALL do so for counts only.

#### Scenario: A metric became ten times faster
- **WHEN** a metric of a known runner class reads a tenth of its baseline
- **THEN** the gate passes and prints the metric, what it read and its baseline

#### Scenario: A faster unknown machine
- **WHEN** a run on an unknown runner class reads a timing at a third of its baseline
- **THEN** nothing is printed for it
