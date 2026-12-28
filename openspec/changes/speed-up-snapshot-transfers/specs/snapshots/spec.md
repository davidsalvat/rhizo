## ADDED Requirements

### Requirement: Files read out of a snapshot
A snapshot's file SHALL be readable from the snapshot in steps, without a
buffer of the file's size: first for its checksum, then as it leaves. No
byte SHALL leave before the checksum is known. The bytes SHALL be those of
the file made whole. If what left does not have that checksum, the last four
bytes SHALL NOT leave, and the reading SHALL fail.

#### Scenario: Steps of any size
- **WHEN** the file of a snapshot, of a tracked save or of a diff is read in steps of any size, by a reader that takes only a part of what it is offered
- **THEN** its bytes are those of the file made whole

#### Scenario: A page changed between the two readings
- **WHEN** one byte of a page changes after the checksum was taken
- **THEN** the reading fails, and the last four bytes have not left

### Requirement: A cell goes on during its save
A suspended cell SHALL be resumed, killed and moved while it is saved, as at
any other time. The file SHALL hold the cell as it was when the save was
asked, whatever is written to its memory since. A resume SHALL NOT be refused
because of the save: if memory cannot hold both, the save SHALL end and say
so. Pages that only the save holds as well SHALL NOT be copied for a change
of domain.

#### Scenario: A cell resumed during its save
- **WHEN** a cell is resumed in the middle of its save's checksum, or between that and the first byte, and it or the kernel for it then writes its pages in each way there is
- **THEN** the file is byte for byte the one saved at once, and the cell ends as it does without a save

#### Scenario: A resume refused during a save
- **WHEN** the cell's resume is refused for want of frames, and is asked again once there are some
- **THEN** the cell is suspended in between as before, then runs, and the file is the one saved at once

#### Scenario: Moved to another domain
- **WHEN** a cell is moved under a parent of another domain during its save, and resumed
- **THEN** its pages are the frames they were

### Requirement: Memory of a save
A save SHALL be refused when memory cannot hold a copy of the pages that the
cell may write before the save ends, and SHALL set that much aside from its
start. It SHALL give it back when the cell is killed and however the save
ends. After a kill the pages that the save reads SHALL stay until it ends, and
`rhizo stats` SHALL count them with the snapshots.

#### Scenario: A cell killed during its save
- **WHEN** a suspended cell is killed while it is saved
- **THEN** nothing is set aside for it any more, its pages count as a snapshot's, the file is whole, and every frame is free after it

#### Scenario: Every way out
- **WHEN** a save is done or cut, its cell suspended, resumed or killed by then, or is refused for want of memory
- **THEN** nothing it set aside stays so
