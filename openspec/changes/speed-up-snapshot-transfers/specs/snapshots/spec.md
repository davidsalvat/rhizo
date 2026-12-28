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
