# Spec Delta

## ADDED Requirements

### Requirement: Promotion under a scope
The kernel SHALL count as moved out of the subtree, and refuse to a scoped
client, a new cell that would be promoted when its parent ends. A cell to
which the operator or another cell gave that policy SHALL still be promoted
when a scoped client ends its parent.

#### Scenario: A cell that would leave at its parent's end
- **WHEN** a client scoped to cell 3 asks for a cell under cell 3 with the policy `promote`, by `run`, `load` or `fork`, or forks a running cell that has it
- **THEN** each is refused as denied, and no cell is made

#### Scenario: The operator's promotion
- **WHEN** the operator starts a cell with the policy `promote` in cell 3's subtree, and a client scoped to cell 3 ends its parent
- **THEN** the cell runs on as a root
