# control-plane

## ADDED Requirements

### Requirement: Lost output is said
Where the kernel did not keep some of a cell's output, those who watch the cell
SHALL get a line with the number of bytes lost, after the output they were
printed with or before the cell's end. A cell can print the same words: the
line is information for a person, and nothing SHALL rely on it.

#### Scenario: Over 1 MiB with nobody watching
- **WHEN** a cell prints over 1 MiB and ends, and the host then asks for its output
- **THEN** the host gets the first 1 MiB, the line `[rhizo: N bytes of output lost, as the kernel had no room for them]` with the number missing, and the cell's end
