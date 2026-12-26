## ADDED Requirements

### Requirement: Locks between cells
A lock on a file of a volume that several cells may write SHALL hold against
all of them. It SHALL be gone when its holder ends, loses its view or is
suspended. A cell SHALL NOT learn of a lock on a file that it does not share.

#### Scenario: Two writers
- **WHEN** two cells each read, add to and write a number in a shared file 1,000 times, under an exclusive lock
- **THEN** the number is 2,000

### Requirement: No locks through a read-only view
A lock asked for, or asked about, through a read-only view SHALL fail with
`ENOLCK`, so that a cell that may only read cannot hold up one that writes, nor
learn what it locks.

#### Scenario: A reader
- **WHEN** a cell with a read-only view asks for a shared lock on one of its files
- **THEN** it receives `ENOLCK`, and the owner's exclusive lock is granted
