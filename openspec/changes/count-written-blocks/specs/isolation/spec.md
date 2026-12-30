## ADDED Requirements

### Requirement: Copies count the file data they write

A copy of a cell or of a template SHALL count the blocks of its files as it
writes them, whenever it got its memory limit, each once, and SHALL count none
it only reads unless its source counts it and has a limit. A write that would
take the copy past its limit SHALL be refused, or end early with what it
wrote counted. What a copy gives up SHALL give back only what it counted. A
suspended cell SHALL count the same once resumed.

#### Scenario: A copy writes the files it got
- **WHEN** a copy of a template with a file is given a memory limit, before or after the copy is made, or a fork of the copy is, and it writes to every block of the file
- **THEN** its count rises by the file's size, and falls by as much once it empties the file

#### Scenario: A copy without room for the blocks it writes
- **WHEN** the limit of such a copy leaves room for less than the file
- **THEN** the write that does not fit is refused, and its count never passes the limit

#### Scenario: A copy is suspended with file data it did not write
- **WHEN** a copy that wrote some of the blocks it got, or none, is suspended and resumed
- **THEN** it counts what it did before, and goes on counting the others as it writes them
