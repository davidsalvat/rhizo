# cell-hierarchy delta

## ADDED Requirements

### Requirement: Limits changed while suspended
A cell the host holds suspended SHALL have, once resumed, the limits and
policies its place in the tree has then, not those it was suspended with.
While suspended it SHALL count for the memory and sockets it holds and the
CPU time it has used, and what is set aside for it SHALL follow its memory limit.

#### Scenario: Lowered and raised
- **WHEN** a suspended cell's limit on memory, sockets or CPU time is lowered, or its memory limit raised, and it is resumed
- **THEN** it gets as much as the new limit says, and no more

#### Scenario: Below what it holds
- **WHEN** the host sets a suspended cell's limit on memory or sockets below what the cell holds, or places a child under it that needs part of that
- **THEN** it is refused, as while the cell runs, and nothing changes

#### Scenario: What is set aside
- **WHEN** a suspended cell's memory limit is changed twice and it is resumed
- **THEN** after each step what its limit leaves unused is set aside, once

#### Scenario: Policies
- **WHEN** a suspended cell gets a deadline, a network budget, an egress policy or an exclusive CPU set, and is resumed
- **THEN** each holds from its resume on
