## ADDED Requirements

### Requirement: Network budgets
A cell MAY have a network budget of its own: bytes per second through
the network card in each direction, and TCP connections through it open
at once. A cell's owner SHALL be the nearest of itself and its
ancestors with a budget of its own; every cell SHALL charge its owner's
budget, so a cell without one shares its owner's. A cell with no owner
SHALL be unlimited on the card.

#### Scenario: Children share their parent's budget
- **WHEN** a cell with a budget of 1 MiB/s and 4 connections makes children through its kernel endpoint without budgets
- **THEN** the children's traffic through the card and the parent's together stay within 1 MiB/s and 4 connections

### Requirement: Network budgets carved from the owner
A budget of a cell's own SHALL be carved from the budget of the owner
above it: refused with `EDQUOT` if it does not fit beside the other
budgets carved from that owner and the connections it has open, given
back when the cell ends, and checked again when the cell moves in the
tree or is copied.

#### Scenario: A carved budget that does not fit
- **WHEN** the host gives a child a budget of 2 MiB/s under a parent whose budget is 1 MiB/s
- **THEN** the change is refused with `EDQUOT` and nothing changes

### Requirement: Deadlines
A cell MAY have a deadline: a time it may stay live and an action,
`suspend` or `kill`, applied to its whole subtree when the time is up,
no earlier. At expiry the deadline SHALL be removed and the expiry
audited. Only the host sets a deadline freely; a client scoped to a
subtree SHALL only add one or make one earlier.

#### Scenario: Suspended at the deadline
- **WHEN** a cell with a child is given a deadline of 200 ms with the action `suspend`
- **THEN** both are suspended no earlier than 200 ms and within 50 ms after it, an `expired` audit record names the cell, and resuming them does not suspend them again

### Requirement: A deadline counts live time
A deadline's clock SHALL run only while its cell is live: it SHALL stop
while the cell is suspended or a template and go on where it stopped
when the cell is resumed. A live copy SHALL keep its source's deadline,
a template's copies SHALL start with the template's time left, and the
children a cell makes SHALL start with none.

#### Scenario: The clock stops while suspended
- **WHEN** a cell with a deadline of 300 ms is suspended after 100 ms for one second and then resumed
- **THEN** it expires about 200 ms after the resume, not at once

### Requirement: Budget changes reach snapshots
A change of a cell's limits, network budget or deadline SHALL follow
the rules of its creation, be refused below what the cell uses, and
reach the cell at once if it is live. A save of a suspended cell SHALL
write its place, policies, limits, network budget and time left as the
tree holds them when it is saved.

#### Scenario: Limits changed while suspended
- **WHEN** a suspended cell's memory limit and network budget are changed and the cell is saved and loaded
- **THEN** the loaded cell has the new memory limit and network budget
