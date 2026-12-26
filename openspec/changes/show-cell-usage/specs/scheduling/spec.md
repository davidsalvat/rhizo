# scheduling

## ADDED Requirements

### Requirement: CPU time counted on request
From when the host first asks for a cell's CPU time, the scheduler SHALL count
every slice of it on every CPU, from when a CPU takes the cell to when it
gives it back. The count SHALL NOT change which cell runs next. While no cell
is counted, giving a cell back SHALL take no instruction more than without
this feature. A copy SHALL start uncounted.

#### Scenario: Two spinning cells
- **WHEN** two cells that never wait share one CPU, and the host asks for their CPU time and again one second later
- **THEN** their counts add up to that second, within 5 %

#### Scenario: Very short slices
- **WHEN** a counted cell without a CPU limit sets a 1 microsecond timer whose signal it ignores, and all its threads wait
- **THEN** its count is at least nine tenths of what the scheduler charges its domain

#### Scenario: The same order
- **WHEN** the same cells run round robin with and without a counted one among them
- **THEN** they run in the same order
