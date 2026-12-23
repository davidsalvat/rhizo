## ADDED Requirements

### Requirement: Saved and loaded files in the audit log
`rhizo save` and `rhizo load` SHALL append a record to the audit log, chained
as the others, with the cells saved or made, the file's path and its
BLAKE2b-512. `rhizo save` SHALL write nothing of the file before its record
is in the log.

#### Scenario: A file saved and loaded
- **WHEN** a cell is saved as a diff, and the file is copied elsewhere and loaded
- **THEN** `rhizo audit tail` shows a `saved` and a `loaded` record with the same digest, each naming its cell and its file
