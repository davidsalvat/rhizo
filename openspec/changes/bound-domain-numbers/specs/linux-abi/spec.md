## MODIFIED Requirements

### Requirement: Identifiers per domain
`getpid` SHALL return the cell's identifier within its domain, counted
from 1 for the domain's root in the order its cells are made, and thread
identifiers SHALL derive from it, so that no identifier tells anything of
other domains. It SHALL be at most 2^31 - 1, a positive `pid_t`: a domain
that gave that one SHALL take no other cell, copy or resumed cell.

#### Scenario: Busy neighbour
- **WHEN** another domain makes and ends 500 cells between the start of two roots
- **THEN** both roots read 1 from `getpid`

#### Scenario: A domain out of numbers
- **WHEN** a domain gave 2^31 - 1, and a child, a copy, a resume or a move into it is asked for
- **THEN** each is refused with nothing changed, and its cells still move to domains of their own
