## ADDED Requirements

### Requirement: Format version 21
Format version 21 SHALL record, in the tree section right before its
`cpu` part, the cell's own network budget (none, or bytes per second and
connections) and its deadline as an action and the time left, with one
encoding each: an action outside `suspend` and `kill`, time left without
an action, and non-zero padding SHALL be refused. Files of version 20
SHALL be upgraded in one step with no budget and no deadline.

#### Scenario: Upgrade
- **WHEN** a version 20 file is loaded
- **THEN** it is upgraded to version 21 with no network budget and no deadline, and the rest of the cell is as before

### Requirement: Budgets restored
A restore SHALL resume the deadline's clock with the time left. A loaded
file's network budget and deadline SHALL be restrictions only, narrowed
by what the load gives.

#### Scenario: Round trip
- **WHEN** a cell with a budget of 512 KiB/s and 8 connections and a deadline of 10 s is suspended after 4 s, saved and loaded
- **THEN** the loaded cell has that budget and about 6 s left before its deadline
