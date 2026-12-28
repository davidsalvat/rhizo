## MODIFIED Requirements

### Requirement: Refused requests of cells are audited
A request on a cell's kernel endpoint refused with `EACCES` SHALL be an audit
record naming the cell and the request, and so SHALL a request to narrow, move
or promote a cell refused with `ENOMEM`.

#### Scenario: Probing for rights
- **WHEN** a cell whose kernel endpoint has the derive right only asks for a channel and for a child
- **THEN** both fail with `EACCES`, and the log holds a `tree-denied` record of the cell for each

#### Scenario: A move without memory
- **WHEN** a cell with nothing left of its limit asks to move its child, and there is no other memory
- **THEN** it fails with `ENOMEM`, the child is where it was, and the log holds a `tree-denied` record of the cell
