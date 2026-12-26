# Delta: cell-hierarchy

## MODIFIED Requirements

### Requirement: Reserved roots
A root with a memory limit SHALL have it reserved: the kernel SHALL refuse
a reserved root whose limits, added to those of the other reserved roots,
exceed what cells can take, and SHALL NOT let an unlimited root or the
kernel's caches take memory a reserved root has not used, its module budget
and its children's limits included. A limit that changes SHALL be admitted
for what it grows by. Socket and descendant limits SHALL be admitted the
same way against the kernel's pools.

#### Scenario: Unlimited neighbour
- **WHEN** an unlimited root takes memory until refused next to a reserved root of 32 MiB
- **THEN** the reserved root can still take all of its 32 MiB

#### Scenario: Budget not used yet
- **WHEN** an unlimited root takes memory until refused next to a reserved root of 48 MiB with a module budget of 16 MiB it has not used, and the reserved root then adds a module of 4 MiB
- **THEN** the module is made and runs

#### Scenario: Memory promised to modules
- **WHEN** nothing is free but what is set aside for that reserved root, and a root of 8 MiB is asked for
- **THEN** it is refused

#### Scenario: Limits that change
- **WHEN** nothing else is free and the limit of a reserved root is raised, or lowered by no more than it has unused
- **THEN** raising it is refused and lowering it is not

## ADDED Requirements

### Requirement: No limit is taken off a cell that gave part of it away
The kernel SHALL refuse to leave a cell that has children or a module budget
without a memory, socket or descendant limit, and SHALL say why.

#### Scenario: No limits with a module budget
- **WHEN** the operator asks for no memory limit (`rhizo policy`) for a cell with a module budget
- **THEN** it is refused, saying that its limits hold the budget and to give it others, and its limits stay
