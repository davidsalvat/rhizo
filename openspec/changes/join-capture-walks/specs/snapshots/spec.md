# snapshots (delta)

## ADDED Requirements

### Requirement: Records written as pages are chosen
A capture SHALL write the record of each page in the walk over the cell's page
tables that decides whether the snapshot refers to the page or copies it. The
memory its records take at most, while pages are copied too, SHALL be set
aside before the capture starts.

#### Scenario: A suspend that copies no page
- **WHEN** a cell is suspended and none of its pages has to be copied
- **THEN** its page tables are walked once to capture it, and its records are written once

#### Scenario: Pages to copy
- **WHEN** a snapshot has to copy some of its cell's pages
- **THEN** its records and data are byte for byte what deciding and writing in two walks gives
