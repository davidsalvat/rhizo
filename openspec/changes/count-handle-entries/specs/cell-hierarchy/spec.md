## ADDED Requirements

### Requirement: The entries of the rhizo directory count
The entries of `/run/rhizo` SHALL count against the memory of the cell that
has them, as a name it makes in its files does, and so SHALL the names of the
views mounted in it and the targets of their links. What a cell asks for and
its limit has no room for SHALL be refused with nothing left of it. An entry
the host puts there SHALL count and SHALL NOT itself be refused for the limit.

#### Scenario: Handles given by the host
- **WHEN** the host grants a cell with a memory limit handles on cells, a channel, a kernel endpoint and a view
- **THEN** each counts as a name of its label does, and as much once the cell was suspended and resumed or promoted

#### Scenario: The host at the limit of a cell
- **WHEN** the host grants handles to a cell that has used all its memory limit and has counted what it inherited
- **THEN** it gets them, and they count past its limit

#### Scenario: Children that ended
- **WHEN** a cell makes children one after the other, whether each has ended or not when it asks for the next
- **THEN** the entry of each counts for it, until it unlinks the entry

#### Scenario: No room for an entry
- **WHEN** a cell asks for a child and its limit has no room for the child's entry
- **THEN** it is refused, no child and no handle is left, and the cell goes on

#### Scenario: No room for a module's names
- **WHEN** a cell adds a file-only module whose names do not fit its limit
- **THEN** it is refused with `ENOMEM` and nothing is mounted

### Requirement: What a copy inherited counts with its first changes
What a copy inherited of names and has not counted yet SHALL count with the
first changes to its files, those of the host as its own, and a change whose
part of it the limit has no room for SHALL be refused, counting nothing.

#### Scenario: The host at the limit of a new copy
- **WHEN** the host grants a handle to a copy whose limit has no room for what it inherited and has not counted yet
- **THEN** the grant is refused and nothing is counted, and it is made once the limit has the room
