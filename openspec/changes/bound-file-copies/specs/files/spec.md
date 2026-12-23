# Files: changes

## ADDED Requirements

### Requirement: Copies of a directory share its names
A copy of a cell that changes a directory SHALL take memory for the
directory's entries, and SHALL share the bytes of the names both keep.

#### Scenario: One name removed from a large directory
- **WHEN** a copy removes one of 4,095 names of 255 bytes
- **THEN** it takes less than 256 KiB of memory
