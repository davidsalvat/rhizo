## ADDED Requirements

### Requirement: Requests count as the asker's CPU time
The time the kernel takes to answer a cell's request, or to refuse it, SHALL
count as the cell's: in its share of the CPUs, in the caps above it and in its CPU time
limit. An `add` of a module that waited for its approver SHALL count as the
time of the cell that asked for it.

#### Scenario: A request takes long
- **WHEN** a cell asks for something that takes the kernel 200 ms, next to a cell that sleeps
- **THEN** at least 200 ms are added to the CPU time of the one that asked and none to the other's, and a CPU time limit that this uses up ends it

#### Scenario: A refused request
- **WHEN** a cell asks for a channel without the right to, and that takes the kernel 200 ms
- **THEN** at least 200 ms are added to its CPU time and none to another's

#### Scenario: A child asked for
- **WHEN** a cell asks for a child, and making it takes the kernel 200 ms
- **THEN** the child runs, and the part of the cell that asked has been charged at least 200 ms

#### Scenario: A request past the cap
- **WHEN** the answer to a cell capped at 0.1 CPU takes 200 ms, while its child sleeps within a cap of its own and its parent spins
- **THEN** the cell and its child stop until that time is paid, its parent runs on, and the cell has its answer

#### Scenario: The asker ends
- **WHEN** a cell asks for a channel and ends while the kernel answers, whether the channel is made or refused
- **THEN** its domain has been charged the time

#### Scenario: An approved add
- **WHEN** a parent approves an `add` its child asked for, and making it takes 200 ms
- **THEN** they are added to the CPU time of the child, not of the parent
