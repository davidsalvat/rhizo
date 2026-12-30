## ADDED Requirements

### Requirement: A kept cell pays by its new cap
From the end of a capped cell on, each cell it leaves SHALL pay what it owes,
its part of that cell's debt included, by its own new cap, also while the end
is still being applied.

#### Scenario: Two cells kept, each with a cap of its own
- **WHEN** a cell capped at 0.01 CPU that owes 10 ms ends and leaves two children of policy `promote`, capped at 0.01 CPU too
- **THEN** each is capped at 0.005 CPU and runs only once ten periods began since the cell went past its cap
