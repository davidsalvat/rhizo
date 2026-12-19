# Spec Delta

## ADDED Requirements

### Requirement: A run sees cells stop on any CPU
On several CPUs, the boot CPU SHALL check a run's stop condition again
soon after a cell ends or the last running cell stops, whichever CPU ran
it, including when that happens after the boot CPU last checked the
condition and before it waits for work.

#### Scenario: Cell stopping on another CPU
- **WHEN** on 4 vCPUs the host runs, 50 times, a new cell that prints a line and sleeps an hour, each run until the cell has printed that line
- **THEN** every run ends less than one second after it started
