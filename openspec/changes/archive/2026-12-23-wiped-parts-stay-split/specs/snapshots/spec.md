## ADDED Requirements

### Requirement: Only marked memory is wiped
A snapshot SHALL hold zeros for the memory in a cell's wipe ranges and the
cell's own bytes for all other memory, whatever the size of the pages that
map it.

#### Scenario: Resumed after marking part of a large page
- **WHEN** a cell marks the first 4 KiB of a split 2 MiB page `MADV_WIPEONFORK`, writes sixteen other parts of it, and is suspended and resumed
- **THEN** it reads zeros in the first 4 KiB and its own contents in the rest
