## ADDED Requirements

### Requirement: Bus locks of cells
On an x86_64 CPU that can report them, each operation of a cell that locks
the bus SHALL trap to the kernel once, on every CPU, and the cell SHALL go on
as if it had not. In the long run the cells of a domain SHALL make no more than
one a millisecond between them, whatever their threads: a thread past that
SHALL rest first, while the cell's other threads run. The time of the trap SHALL count as the cell's;
the rest is no CPU time, and no signal SHALL end it. No cell
SHALL be able to turn this off. A debug exception for any other reason SHALL
have the effect it has without this.

#### Scenario: A cell that locks the bus
- **WHEN** two threads of a cell each make 40 atomic additions across two cache lines, on a CPU that reports bus locks
- **THEN** the kernel takes 80 traps, and the cell ends as on any other CPU

#### Scenario: A few of them
- **WHEN** a cell computes and locks the bus 8 times on the way, more than a millisecond apart, beside another cell that computes
- **THEN** it ends within twice the time it takes without them

#### Scenario: Ordinary programs
- **WHEN** programs that keep their atomic data aligned run
- **THEN** the kernel takes no such trap

#### Scenario: A cell that steps itself
- **WHEN** a cell steps itself over an operation that locks the bus
- **THEN** its handler runs as often as for any other instruction

#### Scenario: A CPU quota
- **WHEN** a cell with a CPU quota locks the bus until its quota is used up
- **THEN** it ends as any cell past its quota, and the cell beside it runs to its end
