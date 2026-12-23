## ADDED Requirements

### Requirement: Large clean pages split on their first write
The first write to a clean 2 MiB page SHALL leave the rest of the page
clean: only the 4 KiB page written SHALL be saved by the next diff, and
nothing SHALL be copied by the write.

#### Scenario: One byte in a large page
- **WHEN** a cell whose state is in 2 MiB pages is saved with tracking, resumed, writes one byte and is suspended and saved as a diff
- **THEN** the diff holds one 4 KiB page of that 2 MiB page, not the whole page

### Requirement: Unchanged read-only pages
A save with tracking SHALL also mark as unchanged every page that is
not writable and not a write-or-execute page, and a diff SHALL write
such a page as a base page record unless it changed. A change of its
permissions, its mapping or its frame SHALL make it changed. A write to
it SHALL still be refused to the cell.

#### Scenario: Program text in a diff
- **WHEN** a cell saved with tracking is resumed, sent one request and saved as a diff
- **THEN** none of its program's read-only or executable pages are in the diff

#### Scenario: Changed behind read-only permissions
- **WHEN** a cell saved with tracking makes a read-only page writable, writes it and makes it read-only again, then is saved as a diff
- **THEN** the diff holds that page, and loading it rebuilt against the base gives the cell's memory exactly
