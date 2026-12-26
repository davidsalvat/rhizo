# isolation

## ADDED Requirements

### Requirement: A published connection marks its cell
A cell SHALL count as having used the network from the first connection to a
published port of it, for all that depends on it (spec `cell-hierarchy`,
"Published templates hold no secrets").

#### Scenario: Template of a published cell
- **WHEN** a client connects to a cell's published port, and the cell is frozen and its template published without `--attest`
- **THEN** the template is refused
