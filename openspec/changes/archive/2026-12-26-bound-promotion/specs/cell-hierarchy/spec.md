## MODIFIED Requirements

### Requirement: Domains are tenants
A domain SHALL be a tenant: a root the host makes or loads and its
descendants, joined by the copies of its cells, which SHALL stay in their
source's domain (roots among them) unless the host places them
elsewhere. A cell promoted to root SHALL start a domain of its own; one
that goes under an ancestor at its parent's end SHALL stay in its domain.

#### Scenario: Copy of a root
- **WHEN** the host forks root A, then A ends
- **THEN** the copy is a root in A's domain with another number, and the domain lives on with it

### Requirement: When a parent ends
Each cell SHALL carry a policy, set by its creator and changed only by an
ancestor or the host, for when its parent ends: `cascade`, the default,
ends it and its descendants (suspended ones discarded, templates
dropped), and `promote` keeps it with its subtree. A cell kept SHALL go
under its nearest living ancestor with a CPU cap or an exclusive CPU set,
in its domain, and become a root if it has none; it SHALL end if that
ancestor has no room for it. No cell SHALL be left without a parent.

#### Scenario: Cascade
- **WHEN** a parent with a running, a suspended and a frozen child, one with a grandchild, exits
- **THEN** all of them end, their snapshots and template are gone, and every frame and reservation comes back

#### Scenario: Promote
- **WHEN** a parent whose child has the policy `promote` exits, and no ancestor of it has a CPU cap or an exclusive CPU set
- **THEN** the child keeps running as a root with its own subtree

#### Scenario: Under a capped ancestor
- **WHEN** a root capped at 0.5 CPU has a child, that child has one of policy `promote`, and the first child exits
- **THEN** the cell kept is a child of the root, with the domain and number it had, and the two together get at most 0.5 CPU

## ADDED Requirements

### Requirement: Promotion sheds no limit
A cell that becomes a root at a cell's request or at its parent's end
SHALL keep the least time left among its own deadline and its former
ancestors', with that deadline's action, and SHALL take its CPU weight
from its former root's, which gets it back when the promoted cell ends.
A promotion by the host SHALL be bound by none of its former ancestors'
limits, and its audit record SHALL name those the cell left.

#### Scenario: A copy promoted before the deadline
- **WHEN** a cell with 300 ms left and the action `kill` forks itself and promotes the copy
- **THEN** the copy is killed when the same 300 ms are up

#### Scenario: Promoted copies weigh no more
- **WHEN** a cell of weight 100 promotes three copies of itself and all spin beside another domain of weight 100 on one CPU
- **THEN** the four together get half of the CPU within 5 %

#### Scenario: The weight comes back
- **WHEN** a root of weight 100 promotes a copy of itself, and the copy ends
- **THEN** the root's weight is 100 again

#### Scenario: Suspended while its parent ends
- **WHEN** a suspended cell of policy `promote` has a parent with a deadline, the parent exits, and the cell is resumed
- **THEN** it runs for no longer than its parent had left

### Requirement: Promotion stays within CPU caps and sets
A cell's request to promote a cell out of a subtree with a CPU cap, or
out of a domain with an exclusive CPU set, SHALL be refused with `EACCES`
and audited. The cells that a capped cell leaves at its end SHALL
together never get more than its cap; one whose part would be nothing
ends. The cells that a root with an exclusive set leaves at its end SHALL
run on the shared CPUs.

#### Scenario: Promoting out of a capped subtree
- **WHEN** a cell capped at 0.25 CPU asks to promote its child
- **THEN** the request fails with `EACCES`, the child stays where it is, and an audit record names the cap

#### Scenario: The capped cell ends
- **WHEN** a root capped at 0.5 CPU with two children of policy `promote` exits, and both spin
- **THEN** each is a root capped at 0.25 CPU

#### Scenario: Out of an exclusive set
- **WHEN** a root with the exclusive CPU set 2-3 asks to promote its child, then a cell between that root and a child of policy `promote` exits
- **THEN** the request fails with `EACCES`, and the cell kept is a child of the root and runs on CPUs 2 and 3 only
