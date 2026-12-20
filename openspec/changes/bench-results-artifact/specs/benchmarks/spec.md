## MODIFIED Requirements

### Requirement: Complete results from CI
The benchmark run on main SHALL publish its complete results, so the
README can be regenerated from them exactly. They SHALL be published as
one file, the results JSON itself, as a workflow artifact, whatever their
size and also when the gate fails.

#### Scenario: Large results
- **WHEN** the results JSON is larger than one annotation
- **THEN** the run's `bench-results` artifact holds the whole file, every metric and the `runner` object included

#### Scenario: Failed gate
- **WHEN** the timing gate fails on main
- **THEN** the run still publishes its `bench-results` artifact
