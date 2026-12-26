## MODIFIED Requirements

### Requirement: Mapped file pages stay within the domain's kept pages
The page cache SHALL keep a domain's file page while a cell maps it, so
the pages a domain's cells map from the cache never exceed the pages kept
for that domain; a file page with no room SHALL be the cell's own copy,
counted in its quota. A page kept SHALL take its frame only: once no file
holds the bytes it was filled from, the kernel keeps no other copy of them.

#### Scenario: New file contents mapped without end
- **WHEN** a cell with an 8 MiB memory quota, in a domain that keeps 64 file pages, writes new contents into a 64 KiB file and maps them, 1024 times or until refused, keeping every mapping
- **THEN** the kernel's free memory drops by at most 8 MiB, 64 pages and 1 MiB, and every frame comes back when it ends

#### Scenario: Old contents of a file mapped
- **WHEN** the same cell runs in a domain that keeps 1024 file pages
- **THEN** the kernel's free memory drops by at most 8 MiB, 1024 pages and 1 MiB, though the file no longer holds the contents of the pages kept

#### Scenario: A file written after a map
- **WHEN** a cell maps a page of a file, writes to the file in any way (part of the page, all of it, a cut inside it) and maps the page again
- **THEN** the new mapping has the new bytes and the first one keeps the old ones
