## MODIFIED Requirements

### Requirement: Tagged address spaces
Switching between cells SHALL NOT flush translations of other cells when the
CPU supports address-space identifiers. An identifier SHALL belong to at most
one live cell of the machine at a time, and a cell's translations SHALL be
removed when it ends, before its identifier is reused.

#### Scenario: Reused identifier
- **WHEN** more cells are created and ended than there are identifiers in use at once
- **THEN** every cell still sees only its own memory

#### Scenario: Cells of two hosts
- **WHEN** a kernel test keeps two cell hosts alive at once and runs a cell of each by turns
- **THEN** each cell still reads what it wrote
