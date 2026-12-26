## MODIFIED Requirements

### Requirement: Identifiers per domain
`getpid` SHALL return the cell's identifier within its domain, counted
from 1 for the domain's root in the order its cells are made, and thread
identifiers SHALL derive from it, so that no identifier tells anything of
other domains. It SHALL be at most 2^31 - 1, a positive `pid_t`, and never
given twice: a domain that gave that one SHALL take no child, copy or moved
cell, and a cell resumed there SHALL keep the number it had.

#### Scenario: Busy neighbour
- **WHEN** another domain makes and ends 500 cells between the start of two roots
- **THEN** both roots read 1 from `getpid`

#### Scenario: A domain out of numbers
- **WHEN** a domain gave 2^31 - 1, and a child, a copy or a move into it is asked for
- **THEN** each is refused with nothing changed and an audit record that names the reason, `ENOMEM` to a cell, and its cells still move to domains of their own

#### Scenario: Resume in a domain out of numbers
- **WHEN** a cell of such a domain is suspended and resumed
- **THEN** it runs on, and reads from `getpid` what it read before

### Requirement: Copies are told apart
`madvise` SHALL accept `MADV_WIPEONFORK` and `MADV_KEEPONFORK` on
private anonymous memory: in every copy of a cell (fork, template copy,
load of a snapshot file, resume) the wiped ranges SHALL read as zero,
and the source SHALL keep its contents. A copy's `getpid` SHALL differ
from its source's, so libraries that detect a fork by it reseed, but for a
cell resumed in a domain that has no number left ("Identifiers per domain").

#### Scenario: Wiped page
- **WHEN** a cell marks a page `MADV_WIPEONFORK`, writes 1 in it, and is forked, copied from a template of it and resumed from its snapshot
- **THEN** each copy and the resumed cell read 0, and the source reads 1

#### Scenario: Copy as a root
- **WHEN** a root whose `getpid` is 1 is frozen as a published template and copied as a new root
- **THEN** the copy's `getpid` is not 1
