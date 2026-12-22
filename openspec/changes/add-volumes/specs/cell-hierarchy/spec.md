## ADDED Requirements

### Requirement: Volumes are capabilities
A cell SHALL reach a volume only through a grant made by the host, at the
path it names, with the right to read or to read and write. Such a grant
SHALL follow the rules of live views: the exposure check on every flow
from a writer to a reader, revocation at any time, and nothing reachable
outside the volume. No derived grant SHALL hold a right its source lacks.

#### Scenario: Read-only grant
- **WHEN** one cell holds a volume read-write and another read-only
- **THEN** the second reads the first's changes at once and its writes, renames and removals fail with `EROFS`

#### Scenario: Revoked
- **WHEN** a volume is revoked from a cell that has a file of it open
- **THEN** its mount point is an empty directory, its descriptor fails with `EIO`, and other holders go on

#### Scenario: Not past a ceiling
- **WHEN** a cell with egress `full` holds a volume for reading and the host grants it read-write to a cell whose exposure ceiling is `none`
- **THEN** the grant is refused
