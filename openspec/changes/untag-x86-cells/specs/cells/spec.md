## MODIFIED Requirements

### Requirement: Tagged address spaces
On AArch64, switching between cells SHALL NOT flush translations of other
cells, and a cell's translations SHALL be removed when it ends, before its
identifier is reused. On x86_64, cells SHALL have no address-space
identifier unless the boot option `tags`, meant for measurements, asks for
them: loading a cell's tables SHALL drop every translation of the CPU.

#### Scenario: Reused identifier
- **WHEN** more cells are created and ended than there are identifiers in use at once
- **THEN** every cell still sees only its own memory

#### Scenario: No identifiers on x86_64
- **WHEN** the kernel boots on x86_64 without the boot option `tags`
- **THEN** no CPU has address-space identifiers turned on
