## ADDED Requirements

### Requirement: Turns count as the cell's CPU time
The time the kernel takes to send a cell's turn to the broker and to take its
answer SHALL count as the cell's CPU time: in its share of the CPUs, in the caps
above it and in its CPU time limit. When one look at the network card also moves
frames that are not the broker's, only the broker's part of it SHALL count.

#### Scenario: A turn takes long
- **WHEN** a cell has a turn answered, and sending it and taking its answer take the kernel 200 ms each, next to a cell that sleeps
- **THEN** at least 400 ms are added to the CPU time of the one with the turn and none to the other's
