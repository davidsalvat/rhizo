## MODIFIED Requirements

### Requirement: Fixed mappings
`mmap` with `MAP_FIXED` SHALL map at the page-aligned address given, in
place of whatever was mapped there (anonymous memory, a file, or nothing);
an address that is not page aligned or a range past the cell's addresses
SHALL fail with `EINVAL`, and an address below 64 KiB with `EPERM`.

#### Scenario: Anonymous memory over a file
- **WHEN** a cell maps a file and then anonymous memory over its last page with `MAP_FIXED`
- **THEN** the call returns the address given and that page reads as zero

#### Scenario: The lowest addresses
- **WHEN** a cell maps a page at 60 KiB and one at 64 KiB, both with `MAP_FIXED`
- **THEN** the first call returns `-EPERM` and the second the address given
