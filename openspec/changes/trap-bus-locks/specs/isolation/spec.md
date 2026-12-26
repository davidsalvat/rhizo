## ADDED Requirements

### Requirement: Bus locks of cells
On an x86_64 CPU that can report them, each operation of a cell that locks
the bus SHALL trap to the kernel once, on every CPU, and the cell SHALL go on
as if it had not. The time of the trap SHALL count as the cell's. No cell SHALL
be able to turn this off. A debug exception for any other reason SHALL have the
effect it has without this.

#### Scenario: A cell that locks the bus
- **WHEN** two threads of a cell each make 40 atomic additions across two cache lines, on a CPU that reports bus locks
- **THEN** the kernel takes 80 traps, and the cell ends as on any other CPU

#### Scenario: Ordinary programs
- **WHEN** programs that keep their atomic data aligned run
- **THEN** the kernel takes no such trap

#### Scenario: A cell that steps itself
- **WHEN** a cell steps itself over 40 operations that lock the bus
- **THEN** its handler runs as often as for any other instruction, and the kernel takes 40 traps

#### Scenario: A CPU quota
- **WHEN** a cell with a CPU quota locks the bus until its quota is used up
- **THEN** it ends as any cell past its quota, and the cell beside it runs to its end

### Requirement: Rate of bus locks
On a CPU that reports them, the cells of a domain SHALL make no more than one
bus lock a millisecond between them in the long run, whatever their threads. A
thread past that SHALL rest first, while the cell's other threads run. One that
a cell steps itself over SHALL count as any other. The rest is no CPU time, and
no signal SHALL end it.

#### Scenario: Rare ones
- **WHEN** a cell locks the bus every two milliseconds, beside another cell that never stops
- **THEN** it goes on at once after each

#### Scenario: Many of them, stepped or not
- **WHEN** a cell makes 40 close together, once stepping itself and once not
- **THEN** it takes 39 milliseconds at least each time

#### Scenario: Many cells of one domain
- **WHEN** 64 cells of a domain each make one as soon as they may, for a second
- **THEN** they make about a thousand in all, each about as many as any other
