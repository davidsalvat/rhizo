# snapshots

## ADDED Requirements

### Requirement: Links in snapshots
From format version 23, a snapshot SHALL keep a cell's symbolic links. Decoding SHALL refuse a link
with an empty target, one longer than 4,095 bytes or holding a zero byte, or
one that has entries. A file of an earlier format version SHALL load as one
without links.

#### Scenario: Across suspend and a file
- **WHEN** a cell with links is suspended, saved, loaded in another VM and resumed
- **THEN** it reads the same targets and opens the same files through them

#### Scenario: A forged target
- **WHEN** a file's bytes give a link an empty target or one of 5,000 bytes
- **THEN** it is refused as corrupt
