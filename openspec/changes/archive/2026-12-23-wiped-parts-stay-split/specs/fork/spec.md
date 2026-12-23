## ADDED Requirements

### Requirement: Pages wiped in part stay split
A 2 MiB page SHALL never be mapped whole while a wipe range
(`MADV_WIPEONFORK`) covers part of it: a split page SHALL stay in 4 KiB
parts once a call changes the wipe ranges inside it, in the cell and in its
copies, and memory made accessible again SHALL be backed by no 2 MiB page
across the edge of a wipe range. A cell with such a page SHALL be forked
like any other.

#### Scenario: Part of a split page marked
- **WHEN** a cell splits a 2 MiB page it shares by writing in it, marks its first 4 KiB `MADV_WIPEONFORK`, writes sixteen other parts and is forked
- **THEN** the fork succeeds, its cell reads zeros in the first 4 KiB and what the source wrote in the other parts, and the source keeps all of it

#### Scenario: Page joined before it is marked
- **WHEN** a cell's page was split and mapped whole again, is shared and split once more, and its first 4 KiB are then marked
- **THEN** a fork reads zeros in the first 4 KiB only

#### Scenario: Inaccessible memory backed again
- **WHEN** a cell marks 4 KiB of its memory, makes the 2 MiB around them inaccessible, is suspended and resumed, makes them writable and writes in them
- **THEN** a copy reads zeros in the 4 KiB marked and what the source wrote elsewhere
