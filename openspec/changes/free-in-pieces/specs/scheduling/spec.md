## ADDED Requirements

### Requirement: One cell's memory holds no CPU for long

Freeing the memory of a cell that ended by itself SHALL let other cells run
and the host work after a bounded amount of memory, whatever the cell held. A
cell with more than that SHALL be freed in time slices charged to it, and
SHALL run none of its code in them.

#### Scenario: A large cell ends beside another
- **WHEN** a cell holding 64 MiB in 4 KiB pages exits on a CPU where another cell computes
- **THEN** the other cell gets its slices as next to a cell that computes, before all of that memory is free

#### Scenario: Many large cells end at once
- **WHEN** cells of one domain take memory and exit over and over, beside a cell of another domain with the same weight that computes
- **THEN** the second domain keeps its share of the CPU

#### Scenario: A cell ended for its CPU time
- **WHEN** a cell holding 64 MiB in 4 KiB pages is ended because its CPU time quota is used up
- **THEN** all its memory comes back

### Requirement: The time of an end is charged

The time spent freeing a cell that ended SHALL be charged to that cell from the
first page, to its domain's weight and to the CPU caps it is under, whoever
ended it: itself, the end of its parent, or a signal from another cell. Only
what the operator kills SHALL be charged to no cell.

#### Scenario: Children that take memory and exit
- **WHEN** a domain's cells make children that take 16 MiB in 4 KiB pages and exit, over and over, beside a domain of the same weight that computes, on one CPU
- **THEN** the first domain gets no more CPU than its share, the freeing included

#### Scenario: Children that end with their parent
- **WHEN** the children that exit are small, and each has a child holding 16 MiB that ends with it
- **THEN** the first domain gets no more CPU than its share, the freeing included

#### Scenario: Children ended by a signal
- **WHEN** the children do not exit, and their parent ends each with `SIGKILL` through its handle
- **THEN** the first domain gets no more CPU than its share, the freeing included

### Requirement: An ending cell counts until its memory is free

Until the memory of a cell that ended is free, the cell SHALL stay in the tree
with its limits, and no one SHALL be told that it ended. What memory limits set
aside SHALL be free at every moment meanwhile. The cell SHALL NOT be suspended,
copied or given input.

#### Scenario: One child after another
- **WHEN** a parent waits for the end of a child that held its whole memory budget and asks for another child of the same size
- **THEN** the second child is made

#### Scenario: A limit that others need
- **WHEN** a large cell without a memory limit ends while a cell without one takes all the memory it can, beside a cell with a limit
- **THEN** the cell with a limit gets every page up to its limit at any moment

### Requirement: Short of memory while a cell ends

A cell without a memory limit that finds no memory while a root cell is ending
SHALL ask again before it is refused or ended, for at most 100 ms.

#### Scenario: A page fault during a large end
- **WHEN** a cell without a memory limit writes to a new page of its stack with no memory left, while a cell holding 64 MiB ends
- **THEN** the write succeeds once memory is free

#### Scenario: Cells that end without end
- **WHEN** a cell without a memory limit finds no memory while root cells keep ending and others take what they give back
- **THEN** it is refused or ended within 100 ms, plus the wait for its turn to run
