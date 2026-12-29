# snapshots

## ADDED Requirements

### Requirement: Links in snapshots
From format version 23, a snapshot SHALL keep a cell's symbolic links.
Decoding SHALL refuse a link with an empty target, one longer than 4,095 bytes
or holding a zero byte, one that has entries, and an open description of a
link. A file of an earlier format version SHALL load as it did, and be refused
if it holds a link or a mark of the next requirement.

#### Scenario: Across suspend and a file
- **WHEN** a cell with links is suspended, saved, loaded in another VM and resumed
- **THEN** it reads the same targets and opens the same files through them

#### Scenario: A forged target
- **WHEN** a file's bytes give a link an empty target or one of 5,000 bytes
- **THEN** it is refused as corrupt

#### Scenario: A version-22 file
- **WHEN** a snapshot file of format version 22 is read, or upgraded and read
- **THEN** both give the same cell, and the upgraded file differs from it only in its version and checksum

### Requirement: Links another cell may have made
From format version 23, a snapshot SHALL say of each directory its cell shares
whether another cell ever could write there. As long as such a directory holds
a link, its links that lead out SHALL fail with `EXDEV` for the cell and its
copies however it comes back: resumed, or loaded from a file with its views or
without, any number of times. Decoding SHALL refuse a directory whose mark is
none of the known values; it cannot be told of one that is not the cell's own.

#### Scenario: Saved, loaded and saved again
- **WHEN** a cell shares `/work`, another cell that may write there makes `/work/out` a link to `/secret`, and the first is saved and loaded, twice, with its views and without
- **THEN** each time its open of `/work/out` fails with `EXDEV`, and that of a link in `/work` to a file there gives the file

#### Scenario: A directory only read by others
- **WHEN** the other cell may only read `/work`, and the first makes the link itself
- **THEN** the loaded cell opens `/secret` through it, and starts programs from `/work`
