# Spec Delta

## MODIFIED Requirements

### Requirement: Reserved children only
Every child's limits SHALL be reserved in full from its parent's budget
when it is made, except a process, which SHALL draw from the limits of its
crew's lead; no other child SHALL draw from a pool shared with its
siblings, and its refusals SHALL depend only on its own use. The budget
record SHALL carry a mode field, `reserved` or `crew`.

#### Scenario: Reserved siblings do not see each other
- **WHEN** a reserved child takes memory until refused while its reserved sibling probes how much it can take, and again with the first idle
- **THEN** the sibling gets exactly as much both times

#### Scenario: A crew within its lead's budget
- **WHEN** the processes of a crew whose lead has 64 MiB, a reserved child of 16 MiB among its children, together take memory until refused
- **THEN** they hold at most 48 MiB in all, and the reserved child can still take all of its own

### Requirement: No ambient authority
A new cell SHALL hold no handle but those its creator gives it, and a
loopback network of its own that no other cell shares: no channel, no
cell handle, no view, no kernel endpoint and, by default, egress `none`.
A process is not a new party: it SHALL act with the handles, views, network
and egress of its crew.

#### Scenario: A new cell looks around
- **WHEN** a cell created with no grants lists `/run/rhizo`, connects to every loopback port and opens every descriptor number up to 1023
- **THEN** it finds only an empty `inbox` and `generation`, every connection is refused, and only its own descriptors open

## ADDED Requirements

### Requirement: Handles of a crew
A grant SHALL be held by the crew, whichever of its processes uses it.
Descriptors that a fork passes on SHALL go on working in the child with
the parent's grants. A fork SHALL add no entry to `/run/rhizo` and no
grant. The bounds on a cell's handles and channels, its egress policy and
its module policy SHALL hold for the crew as a whole, and a revoked grant
SHALL stop working in all its processes at once.

#### Scenario: A fork passes a channel on
- **WHEN** a cell holding a channel forks and the child sends a message on the descriptor it inherited
- **THEN** the peer receives it as from the parent, and `/run/rhizo` lists in the child what it lists in the parent

#### Scenario: A revoked channel
- **WHEN** the host revokes a grant whose descriptor three processes of a crew hold
- **THEN** each of them gets the error of a revoked handle from then on
