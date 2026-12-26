## MODIFIED Requirements

### Requirement: Tagged address spaces
Switching between cells that have run on a CPU before SHALL NOT flush
translations of other cells when the CPU supports address-space identifiers.
A cell's translations SHALL be removed before its identifier is reused: on
x86_64, by dropping every translation of a CPU before a cell first runs on
it, and before it runs there again after its rights to its memory shrank.

#### Scenario: Reused identifier
- **WHEN** more cells are created and ended than there are identifiers in use at once
- **THEN** every cell still sees only its own memory
