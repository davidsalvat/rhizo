## ADDED Requirements

### Requirement: An entry names only its own handle
An entry of `/run/rhizo` whose handle was revoked or ended SHALL reach no
other handle, whatever the kernel gave its number to since: opening it or
naming it in a request SHALL fail, and removing it SHALL drop no handle.

#### Scenario: A number given again
- **WHEN** a cell's handle is revoked, another handle takes its number, and the cell opens, connects to and removes its old entry
- **THEN** each open and connect is refused, the removal succeeds, and the other handle still works
