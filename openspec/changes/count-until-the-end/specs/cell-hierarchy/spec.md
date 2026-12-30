# Cell hierarchy

## ADDED Requirements

### Requirement: A copy counts what it changed until it ends
What a cell with a memory limit counts for a file, a directory, a pipe or the
like that it got from its template and copied to change it SHALL count until the
cell ends or is suspended. So SHALL what it copies of what it still shares after
it joined another domain. What it shares only with its own forks SHALL count until they
let go of it.

#### Scenario: A copy of a template was written input
- **WHEN** a copy of a template with unread input is written more input, and then makes a file at its limit
- **THEN** it counts the old bytes until it ends

#### Scenario: A copy that forks and changes the same
- **WHEN** a copy of a template changes a file, and does so again after each of three forks of it, which end
- **THEN** it counts as much after the third as after the first
