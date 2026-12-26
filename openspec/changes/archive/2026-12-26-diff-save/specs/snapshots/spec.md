## ADDED Requirements

### Requirement: Tracked pages
After a save with tracking, every private writable page of the
suspended cell that is not a write-or-execute page SHALL be marked
clean. A resumed cell SHALL find its clean pages
readable and writable as before; its first write to a clean page SHALL
clear the mark without copying the page, and a copy-on-write copy SHALL
never be clean. The marks SHALL pass through any number of suspends and
resumes, and a cell never saved with tracking SHALL take no fault for
them.

#### Scenario: First write clears the mark
- **WHEN** a cell with 8 MiB is saved with tracking, resumed, writes one byte in one page and is suspended again
- **THEN** exactly one page of its snapshot is not clean, and no page was copied

#### Scenario: Untracked cells
- **WHEN** a cell never saved with tracking is resumed and writes to every page
- **THEN** it takes no fault for clean marks

### Requirement: Diff saves
A save with the diff flag SHALL name the export id of the cell's last
tracked save, and SHALL be refused if that is not its last tracked save.
It SHALL write every clean page as a base page record and copy every
other page; with tracking, it SHALL get a new export id and mark every
page clean again. A diff rebuilt against its base SHALL restore what a
whole save of the same snapshot restores.

#### Scenario: Diff of one request
- **WHEN** `agent_state` with 8 MiB is saved with tracking, resumed, sent one request, suspended and saved as a diff
- **THEN** the diff holds only the pages the request wrote, and loading it rebuilt against the first file gives the same answers as a whole save

#### Scenario: Stale base
- **WHEN** a diff save names an export id other than the cell's last tracked save
- **THEN** it is refused and nothing is sent

### Requirement: Format version 19
Format version 19 SHALL record the export id of a tracked save and the
id or base digest a diff is relative to; a diff SHALL stand alone
together with its base files, and end with its checksum like any file.
Files of version 18 SHALL be upgraded with no ids.

#### Scenario: Upgrade from 18
- **WHEN** a version 18 file is upgraded
- **THEN** it loads with no export id and no base, and restores what it restored before
