## ADDED Requirements

### Requirement: Ends count as the parent's CPU time
The time the kernel takes to end a cell that has a parent, to free what it had and
to end the cells below it SHALL count as the parent's CPU time: in its share of
the CPUs, in the caps above it and in its CPU time limit. The end of a root SHALL
count as no cell's.

#### Scenario: A child exits
- **WHEN** a child exits, and freeing what it had takes the kernel 200 ms
- **THEN** at least 200 ms are added to the CPU time of its parent

#### Scenario: A subtree ends
- **WHEN** a child with children of its own ends, and ending them takes the kernel 200 ms
- **THEN** at least 200 ms are added to the CPU time of the child's parent

#### Scenario: A root ends
- **WHEN** a root ends
- **THEN** no other cell is charged the time it takes
