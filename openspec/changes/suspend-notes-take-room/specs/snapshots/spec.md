## ADDED Requirements

### Requirement: Room for what a suspend notes

What a suspend notes of the files of a copy SHALL take its room first, with
the room of the snapshot: without it the suspend SHALL be refused and the cell
SHALL go on. The suspended cell SHALL count the note against its memory, past
its limit if need be, until it is resumed or ends. A resume SHALL NOT be
refused for what the note takes of the limit.

#### Scenario: A copy is suspended short of memory
- **WHEN** a copy that has not written the files it got is suspended with any number of frames free
- **THEN** it is suspended, or goes on with its files, and the kernel stays within its reserve

#### Scenario: A copy at its limit is resumed
- **WHEN** the note takes a frame of the limit of a suspended copy that has set aside no more than its files take as they come back, and another cell took all the memory it could
- **THEN** the copy is resumed

#### Scenario: A suspended copy is given less than it holds
- **WHEN** the host gives a suspended copy a limit below what it counts, the note included
- **THEN** the limit is refused
