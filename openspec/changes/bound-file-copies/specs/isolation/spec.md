# Isolation: changes

## ADDED Requirements

### Requirement: Copies of shared files ask for memory
Before the kernel copies any part of the files a cell shares with its
copies, it SHALL make sure of the memory for it, keeping its reserve.
Without it the cell's call SHALL fail with `ENOMEM`, or `ENOSPC` when it
writes or truncates a file, and SHALL change nothing. An operation of the
host SHALL be refused in the same way.

#### Scenario: Many copies change a large directory
- **WHEN** a cell with 4,095 directories of the longest names is forked 200 times and each copy removes one
- **THEN** each removal works or fails with `ENOMEM`, the kernel keeps running, and every frame comes back

#### Scenario: Several CPUs at once
- **WHEN** copies of a cell change a large directory on 4 CPUs at once with little memory left
- **THEN** the kernel's reserve is not spent on their copies

#### Scenario: Refused, then with memory
- **WHEN** a copy's removal of a name fails with `ENOMEM` and memory is free again later
- **THEN** the name was still there and the same call removes it

### Requirement: Closing without memory
Unlike on Linux, a `close` refused because there is no memory for a copy
SHALL leave the descriptor open, and `dup2` and `dup3` over an open
descriptor SHALL leave both descriptors as they were. The end of a cell
SHALL need no memory and SHALL NOT be refused.

#### Scenario: Refused close
- **WHEN** a fork's first change to its descriptors is a `close` and there is no memory to copy them
- **THEN** it fails with `ENOMEM`, the descriptor still works, and closing it again with memory free succeeds

#### Scenario: Ending without memory
- **WHEN** a copy that shares its files ends while no memory is left
- **THEN** it ends and gives back all it holds

### Requirement: Inherited names are counted once
A copy of a cell SHALL count the names of a directory it inherited against
its memory before it changes that directory, also when no other cell holds
the directory any more. It SHALL never count more names than it holds,
however often the cells fork.

#### Scenario: Fork and change, again and again
- **WHEN** a cell forks and changes the same directory many times, its copies ending in between
- **THEN** the memory counted for it does not grow

#### Scenario: The source changes first
- **WHEN** a cell forks, changes a directory, and its copy then changes the same directory
- **THEN** the names of the directory are counted for both
