## MODIFIED Requirements

### Requirement: Volume limits
A volume SHALL hold at most its size in file data, holes before a file's
last written block included, and at most its number of files and
directories; past either, a write or a new name SHALL fail with `ENOSPC`.
Both SHALL change only when the host grows the volume. Overwriting data a
file holds SHALL NOT fail for lack of space.

#### Scenario: Full volume
- **WHEN** a cell fills a volume, writes one block more, and then overwrites a file and calls `fsync`
- **THEN** the extra write fails with `ENOSPC` and the overwrite is kept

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

### Requirement: Host disk taken by a volume
A volume SHALL NOT write more of the store's file than its present limits
need, whatever it may grow to.

#### Scenario: Room not used
- **WHEN** a cell overwrites the files of a volume many times over, and the volume was made for four times its size
- **THEN** the volume wrote no block past its size, its cache and the logs for that size
