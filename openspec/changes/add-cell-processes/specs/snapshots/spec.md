# Spec Delta

## ADDED Requirements

### Requirement: Crews in snapshots
A snapshot (format version 24) SHALL hold each cell's `procs` flag and
budget mode, and with a crew's lead its process records (parent, group,
session, exit signal, ended processes not reaped) and the shared files,
descriptions and pipes, once. A snapshot of version 23 SHALL upgrade to
one with no process state. A `fork` or `execve` in the middle SHALL never
be recorded. A process SHALL NOT be saved without its crew.

#### Scenario: A crew saved and loaded
- **WHEN** a shell with a pipeline waiting on a full pipe is saved with `rhizo save --tree` and loaded in another VM
- **THEN** the pipeline completes with the output it gives without the save

#### Scenario: A version-23 file
- **WHEN** a snapshot file saved by a version-23 kernel is upgraded and loaded
- **THEN** the cell resumes without `procs`, in mode `reserved`, with no process state

#### Scenario: Locked ranges
- **WHEN** a crew is saved and loaded while one process holds an exclusive `F_SETLK` range that another asks for
- **THEN** the other is still refused it, and gets it once the first lets it go

#### Scenario: Records that do not fit together
- **WHEN** a bundle is loaded whose records name a parent that is no member, two members with one number, or more members than the lead's limit
- **THEN** it is refused before any cell is made

### Requirement: A cell's executable in snapshots
A snapshot (format version 24) SHALL hold which file each cell's program was
started from, with the bytes it had then, also if its name is gone or names
other bytes. A snapshot of version 23 SHALL upgrade to one with no such file.

#### Scenario: A program written over
- **WHEN** a cell whose program's file was written over since it started is saved and loaded
- **THEN** `/proc/self/exe` reads the bytes the cell was started from, and the path the new ones
