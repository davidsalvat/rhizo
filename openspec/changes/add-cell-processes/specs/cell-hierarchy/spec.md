# Spec Delta

## MODIFIED Requirements

### Requirement: Reserved children only
Every child's limits SHALL be reserved in full from its parent's budget
when it is made, except a process child, which SHALL draw from its
family root's reserved limits; no other child SHALL draw from a pool
shared with its siblings, and its refusals SHALL depend only on its own
use. The budget record SHALL carry a mode field, `reserved` or
`family`.

#### Scenario: Reserved siblings do not see each other
- **WHEN** a reserved child takes memory until refused while its reserved sibling probes how much it can take, and again with the first idle
- **THEN** the sibling gets exactly as much both times

#### Scenario: A family within its root's budget
- **WHEN** the processes of a family rooted at a cell of 64 MiB together take memory until refused
- **THEN** they hold at most 64 MiB in all, and a reserved sibling of the root can still take all of its own

### Requirement: No ambient authority
A new cell SHALL hold no handle but those its creator gives it, and a
loopback network of its own that no other cell shares, except a process
child, which shares its family's: no channel, no cell handle, no view,
no kernel endpoint and, by default, egress `none`. A process child SHALL
hold no handle, and its parent's egress.

#### Scenario: A new cell looks around
- **WHEN** a cell created with no grants lists `/run/rhizo`, connects to every loopback port and opens every descriptor number up to 1023
- **THEN** it finds only an empty `inbox` and `generation`, every connection is refused, and only its own descriptors open

#### Scenario: A fork inherits no handle
- **WHEN** a cell holding a channel, a cell handle, an accelerator handle and its kernel endpoint forks
- **THEN** the child's descriptors of them are closed and its `/run/rhizo` holds only `inbox` and `generation`
