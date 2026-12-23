## ADDED Requirements

### Requirement: Synchronizing files of a volume
On a file or directory of a volume, `fsync` and `fdatasync` SHALL return
once every earlier change to the volume is durable, and a `write` through
a descriptor opened with `O_SYNC` or `O_DSYNC` once its data is. They
SHALL fail with `EIO` if the disk failed. On a cell's own files in memory
they SHALL return at once.

#### Scenario: O_DSYNC
- **WHEN** a cell writes through a descriptor opened with `O_DSYNC` and the VMM is killed once the write returned
- **THEN** the next boot finds the data

### Requirement: Whole counts on files of a volume
A `read` or `write` on a file of a volume SHALL move as many bytes as on
Linux: a count is short only at the end of the file, for lack of space,
at a fault or after a signal. A thread waiting for the disk SHALL use no
CPU, and other threads of its cell SHALL run meanwhile.

#### Scenario: A read larger than the cache
- **WHEN** a cell reads 16 MiB in one call from a file of a volume with a 1 MiB cache
- **THEN** the call returns 16 MiB with the file's data

### Requirement: File locks are refused
The kernel has no advisory file locks: `flock`, and `fcntl` with a lock
command, SHALL fail on every file, and SHALL NOT report a lock as held or
as free.

#### Scenario: A program that locks
- **WHEN** a cell asks for an exclusive lock on a file, of its own or in a volume, through `flock` and through `fcntl(F_SETLK)`
- **THEN** both calls fail
