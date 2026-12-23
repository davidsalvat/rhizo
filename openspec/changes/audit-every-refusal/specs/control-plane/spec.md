## ADDED Requirements

### Requirement: Refused requests of cells are audited
A request on a cell's kernel endpoint refused with `EACCES` SHALL be an audit
record naming the cell and the request.

#### Scenario: Probing for rights
- **WHEN** a cell whose kernel endpoint has the derive right only asks for a channel and for a child
- **THEN** both fail with `EACCES`, and the log holds a `tree-denied` record of the cell for each

### Requirement: Denials leave room in the audit ring
Records of denials SHALL take the kernel's 64 KiB of audit records only up to
half, so that cells cannot displace records of what the host does. Those that
find no room SHALL be counted as dropped.

#### Scenario: Cells flood the ring
- **WHEN** hundreds of cells are denied without end while the host takes no records, and the host then sets a policy
- **THEN** the policy's record is in the ring, with the number of records dropped before it
