## ADDED Requirements

### Requirement: Refused requests of cells are audited
A request on a cell's kernel endpoint refused with `EACCES` SHALL be an audit
record naming the cell and the request.

#### Scenario: Probing for rights
- **WHEN** a cell whose kernel endpoint has the derive right only asks for a channel and for a child
- **THEN** both fail with `EACCES`, and the log holds a `tree-denied` record of the cell for each

### Requirement: Cells leave room in the audit ring
Records of what cells cause, denials or not, SHALL take the kernel's 64 KiB of
audit records only up to half, so that cells cannot displace records of what the
host does. Each that finds no room SHALL be counted as one dropped record.

#### Scenario: Cells flood the ring
- **WHEN** hundreds of cells are denied without end while the host takes no records, and the host then sets a policy
- **THEN** the policy's record is in the ring, with the number of records dropped before it

#### Scenario: Adds asked without end
- **WHEN** a parent refuses its child's adds over and over while the host takes no records, and the operator then answers another add
- **THEN** that add was in the operator's list, and the operator's answer is in the ring
