## ADDED Requirements

### Requirement: Wiped pages in diffs
A page of a wipe range (`MADV_WIPEONFORK`) SHALL never be recorded as
unchanged since a tracked save: a diff SHALL hold it as zeros, whatever its
base holds, so that a load of the diff reads what a load of a whole save of
the same snapshot reads.

#### Scenario: A saved page marked to be wiped
- **WHEN** a cell writes a page, is saved with tracking and resumed, marks the page `MADV_WIPEONFORK` without writing it, and is suspended, saved as a diff and loaded from it
- **THEN** the loaded cell reads zeros in the page, of 4 KiB or 2 MiB, as one loaded from a whole save does
