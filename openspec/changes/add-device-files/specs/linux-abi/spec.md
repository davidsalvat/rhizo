## ADDED Requirements

### Requirement: Calls on device files
A read SHALL give nothing from `/dev/null`, zeros from `/dev/zero` and
`/dev/full`, and bytes of the generator behind `getrandom` from
`/dev/random` and `/dev/urandom`. A write SHALL succeed and keep nothing,
but for `/dev/full`, where it SHALL fail with `ENOSPC`. `lseek` SHALL answer
0, and `poll` that they are ready.

#### Scenario: Same behavior as Linux
- **WHEN** a C program reads, writes, seeks, polls, maps and lists the devices as a cell and on Linux
- **THEN** both print the same output

### Requirement: Mappings of device files
A private mapping of `/dev/zero` SHALL be anonymous memory; any other mapping
of a device SHALL fail with `ENODEV`.

#### Scenario: Memory from the zero device
- **WHEN** a cell maps `/dev/zero` with `MAP_PRIVATE` and writes to it
- **THEN** the pages read as zero but for what it wrote

### Requirement: Long reads of device files
A long read of a device SHALL give up the CPU as a long `getrandom` does, and
SHALL still give all it was asked for (`readv` MAY give less). Random bytes
given to a cell SHALL never be given to a copy of it.

#### Scenario: A copy in the middle of a read
- **WHEN** a cell is forked in the middle of a long read of `/dev/urandom`
- **THEN** the bytes the copy reads are not those of its source

### Requirement: Setting times
`utimensat` SHALL succeed on a file that exists and change nothing, since
files keep no times, and fail as `stat` fails otherwise. Times that are not
valid SHALL fail with `EINVAL`.

#### Scenario: touch
- **WHEN** a cell runs `touch` on a file that exists and on one that does not
- **THEN** both succeed, and the second file exists

### Requirement: Changing directory by descriptor
`fchdir` SHALL make the directory a descriptor is open on the working
directory, in a view too, and fail with `ENOTDIR` for anything else.

#### Scenario: Back to where it was
- **WHEN** a cell opens `.`, changes to another directory and calls `fchdir` with that descriptor
- **THEN** `getcwd` gives the first directory
