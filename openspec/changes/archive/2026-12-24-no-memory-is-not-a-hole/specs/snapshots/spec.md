## ADDED Requirements

### Requirement: A page not restored for lack of memory
A page of a lazily resumed cell that cannot be restored for lack of memory
SHALL stay in the snapshot whole, no part of it mapped and nothing mapped in
its place. The system call that needed it SHALL fail, and an access of the
cell's own code SHALL be a fault of the cell. Once there is memory, the page
SHALL be restored with its contents.

#### Scenario: Permissions asked while memory is short
- **WHEN** a lazily resumed cell calls `mprotect` on 2 MiB not restored yet while there is memory for a part of them only, and again once there is enough
- **THEN** the first call returns `ENOMEM`, the second succeeds, and the cell reads back what it had written
