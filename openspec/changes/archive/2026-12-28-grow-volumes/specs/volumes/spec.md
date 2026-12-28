## MODIFIED Requirements

### Requirement: Volume limits
A volume SHALL hold at most its size in file data, holes before a file's
last written block included, and at most its number of files and
directories; past either, a write or a new name SHALL fail with `ENOSPC`.
Both SHALL change only when the host grows the volume. `ftruncate` to more
than the volume's size SHALL fail with `EFBIG`. Overwriting data a file
holds SHALL NOT fail for lack of space.

#### Scenario: Full volume
- **WHEN** a cell fills a volume, writes one block more, and then overwrites a file and calls `fsync`
- **THEN** the extra write fails with `ENOSPC` and the overwrite is kept

### Requirement: Volume memory set aside
The kernel SHALL set aside a volume's memory (its cache, maps and names),
which only a growth changes, when it is first granted, refuse the
grant if it does not fit, and take it back once no grant on the volume is
left. All volumes together SHALL take at most a quarter of the memory
cells share. A refused grant SHALL change neither memory, nor the disk,
nor the cell, and one refused for memory SHALL say how much the volume
needs and how much is left.

#### Scenario: Memory back
- **WHEN** a volume is granted, filled, read and revoked from its only holder
- **THEN** free memory is as before the grant

#### Scenario: Too much for the machine
- **WHEN** volumes are granted one after another until the next would take them past a quarter of the memory cells share
- **THEN** that grant is refused, free memory and the store are as before it, and the volumes granted earlier work on

## ADDED Requirements

### Requirement: Growing a volume
The host SHALL be able to raise a volume's size and number of files, up to
the largest it was made for, while cells use it and without copying its data.
Its cells SHALL NOT need to open anything again. A growth that is refused, for
memory included, SHALL leave the volume, the memory and the store as they
were.

#### Scenario: Full, then grown
- **WHEN** a cell's write failed with `ENOSPC`, the host grows the volume, and the cell makes the same write again on the same descriptor
- **THEN** the write succeeds, and another cell that read the volume meanwhile saw no error

#### Scenario: A flush fails meanwhile
- **WHEN** a flush of the disk fails while a volume that cells use grows
- **THEN** the growth is answered as failed, the volume keeps its limits, and asked for again it grows

#### Scenario: Past the largest
- **WHEN** the host asks for more than the largest size the volume was made for
- **THEN** it is refused with that size and nothing changes

#### Scenario: No memory for it
- **WHEN** a growth would take all volumes past a quarter of the memory cells share
- **THEN** it is refused with what it needs and what is left, and cells go on with the volume as it was

### Requirement: Growth and power loss
After a power loss at any moment of a growth, the volume SHALL attach with its
size before it or after it, at a commit no older than the last acknowledged.
Once a growth was answered as done, the new size SHALL survive a power loss.

#### Scenario: Power cut at every request of a growth
- **WHEN** a volume grows while a cell writes and calls `fsync`, on a simulated disk whose power is cut at any request
- **THEN** it attaches with one of the two sizes and equals its state at a commit no older than the last acknowledged

### Requirement: A volume table in doubt
The kernel SHALL NOT let a cell use a volume by a table of the store that a
power loss could still undo: after a boot, and after a write of the table that
failed, it SHALL make the table it read durable first.

#### Scenario: A flush of the table failed
- **WHEN** the flush of a new table fails, the volume it speaks of is attached all the same, a cell's `fsync` there returns 0, and the power is lost
- **THEN** the volume attaches with what the cell wrote

### Requirement: Host disk taken by a volume
A volume SHALL NOT write more of the store's file than its present limits
need, whatever it may grow to.

#### Scenario: Room not used
- **WHEN** a cell overwrites the files of a volume many times over, and the volume was made for four times its size
- **THEN** the volume wrote no block past its size, its cache and the logs for that size
