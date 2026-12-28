## MODIFIED Requirements

### Requirement: Bounded file data
A cell SHALL hold at most 256 MiB of file data of its own; a write past
that bound SHALL fail with `ENOSPC`, and a file of its own SHALL NOT grow
past 256 MiB (`EFBIG`). Files in a volume granted to it are bounded by
the volume instead.

#### Scenario: Out of file space
- **WHEN** a cell holding 256 MiB of file data writes a new block
- **THEN** the write fails with `ENOSPC` and the kernel keeps running

#### Scenario: A runtime larger than 64 MiB
- **WHEN** a cell is given a 121 MiB executable among its files
- **THEN** it holds the whole file and can start it

#### Scenario: A large file in a volume
- **WHEN** a cell granted a 1 GiB volume writes a 300 MiB file in it
- **THEN** the writes succeed and the bound on the cell's own files is unchanged
