## ADDED Requirements

### Requirement: Copying a cell that is still being restored

A copy, suspend or freeze of a cell with pages still to restore SHALL wait
until they are restored, while the host answers other requests and cells run.
The cell SHALL be copied as it is when the wait ends. If the cell ends or is
suspended meanwhile, the request SHALL be refused, leaving nothing behind.

#### Scenario: Requests during the first copy
- **WHEN** a cell of 64 MiB is loaded from a file and copied, and the host sends `ps` meanwhile
- **THEN** `ps` is answered before the copy is made, and the copy holds the cell's memory

#### Scenario: The cell writes while it waits
- **WHEN** the cell writes to its memory between the request and the copy
- **THEN** the copy holds what it wrote

#### Scenario: The cell is suspended meanwhile
- **WHEN** the host suspends the cell before the copy is made
- **THEN** the copy is refused, and the cell resumed later has all its memory
