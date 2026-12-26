## ADDED Requirements

### Requirement: Locks across suspend and copies
No cell SHALL go on as if it held a lock on a shared file that it has lost. In
a copy of a cell, and in a cell resumed or loaded, the descriptors that held
one SHALL fail with `EIO` until closed. `flock` locks on the cell's own files
SHALL be kept.

#### Scenario: Suspended with a lock on a shared file
- **WHEN** a cell is suspended while it holds a lock on a shared file, another cell takes the lock and writes, and the first is resumed and writes through its descriptor
- **THEN** its write fails with `EIO`, and works once it has opened the file again

#### Scenario: Forged locks
- **WHEN** a saved file has two descriptions with exclusive `flock` locks on one file
- **THEN** it is refused

#### Scenario: An open file without a lock
- **WHEN** a cell with a file of a volume open and no lock on it is suspended and resumed
- **THEN** its descriptor works as before
