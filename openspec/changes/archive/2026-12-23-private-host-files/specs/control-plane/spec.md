## ADDED Requirements

### Requirement: Files that hold a cell's memory
Every file `rhizo` writes that holds a cell's memory (`save`, `snapshot
upgrade`, `module build`, `module approve`) SHALL be readable and writable
by its owner alone, whatever was there before and whatever the umask gives.
Its bytes SHALL be written to a new file no other write shares, and take the
name asked for only once whole. No link SHALL be followed, a target that is
no regular file SHALL be refused, and a write that fails SHALL leave nothing.

#### Scenario: Saves at once
- **WHEN** two cells are saved at once to names that differ only in their extension
- **THEN** each file holds its own cell

#### Scenario: A file others could read
- **WHEN** a cell is saved over a file with mode `0644`
- **THEN** the file holds the cell, with mode `0600`

#### Scenario: A link at the target
- **WHEN** a cell is saved to a name that is a link to another file
- **THEN** the other file stays as it was, and the name is a new regular file
