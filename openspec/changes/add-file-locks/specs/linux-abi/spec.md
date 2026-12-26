## REMOVED Requirements

### Requirement: File locks are refused
**Reason**: the kernel has advisory locks now.
**Migration**: none; the calls that failed work.

## ADDED Requirements

### Requirement: File lock calls
The kernel SHALL implement `flock`, and `fcntl` with `F_GETLK`, `F_SETLK`,
`F_SETLKW`, `F_OFD_GETLK`, `F_OFD_SETLK` and `F_OFD_SETLKW`, on regular files
and directories with Linux semantics and error numbers. It SHALL NOT report a
lock as held that it does not keep.

#### Scenario: Same behavior as Linux
- **WHEN** a C program takes, asks about, splits and leaves locks of each kind as a cell and on Linux
- **THEN** both print the same output

#### Scenario: SQLite on a file
- **WHEN** a cell makes a database in a file, writes rows and reads them from a second connection
- **THEN** it reads the rows

### Requirement: Waiting for a lock
A thread that waits for a lock SHALL use no CPU, SHALL go on once the lock is
free, and SHALL be interrupted by signals as on Linux. Its cell SHALL be
killed and suspended as one that waits for a pipe.

#### Scenario: The holder is killed
- **WHEN** a cell waits for a lock on a shared file and the cell that holds it is killed
- **THEN** the waiting cell gets the lock

### Requirement: Bounded locks
A cell SHALL hold at most 1,024 locks on its own files and 256 in each shared
volume, and a volume at most 4,096 of all its cells; one more SHALL fail with
`ENOLCK`. So SHALL a call that would wait when 1,024 cells wait in the volume
already. The memory locks take SHALL count against the cell that holds them.

#### Scenario: Too many
- **WHEN** a cell locks every second byte of a file until a call fails
- **THEN** the call that fails gives `ENOLCK`, and the locks it has stay
