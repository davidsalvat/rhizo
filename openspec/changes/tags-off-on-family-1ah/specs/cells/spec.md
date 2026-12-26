## MODIFIED Requirements

### Requirement: Tagged address spaces
Switching between cells SHALL NOT flush translations of other cells when the
CPU supports address-space identifiers, but on AMD family 1Ah under a
hypervisor, where no identifier SHALL be in use and every switch SHALL flush.
A cell's translations SHALL be removed when it ends, before its identifier is
reused.

#### Scenario: Reused identifier
- **WHEN** more cells are created and ended than there are identifiers in use at once
- **THEN** every cell still sees only its own memory

#### Scenario: A CPU whose identifiers stay off
- **WHEN** the kernel boots on AMD family 1Ah under a hypervisor
- **THEN** no CPU has identifiers turned on, and the console says so once
