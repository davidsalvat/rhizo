## ADDED Requirements

### Requirement: Memory set aside is free memory
The kernel SHALL NOT set aside more memory for cells than is free. Memory a
cell with a memory limit gives back while a copy of it, a snapshot or the
kernel still holds it SHALL NOT be set aside for it again until as much
memory that no other cell was promised is free. From then on the kernel
SHALL keep cells without a memory limit and its own caches off that memory.

#### Scenario: A page a copy still holds
- **WHEN** a reserved root of 32 MiB unmaps 24 MiB that its fork still holds, next to a cell without a limit that took memory until refused
- **THEN** another reserved root of 32 MiB still takes all of its 32 MiB

#### Scenario: A cell that forks itself
- **WHEN** a cell limited to 64 MiB takes 40 MiB, forks a child of itself and unmaps the 40 MiB, twice
- **THEN** a reserved root of 32 MiB in another domain still takes all of its 32 MiB

#### Scenario: Copies that ended
- **WHEN** a reserved root of 32 MiB takes 24 MiB, is forked, unmaps them and its fork ends, ten times, and then a cell without a limit takes memory until refused
- **THEN** the root still takes all of its 32 MiB

### Requirement: Writes to shared pages use the cell's own memory
A write by a cell with a memory limit to a page it shares with a copy SHALL
succeed while part of its limit is set aside for it, whatever other cells
took, and SHALL NOT take memory set aside for any other cell.

#### Scenario: A forked cell beside a full machine
- **WHEN** a reserved root of 32 MiB holding 8 MiB is forked, a cell without a limit takes memory until refused, and the root writes every page of its 8 MiB
- **THEN** every write succeeds, and another reserved root still takes all of its limit

### Requirement: Resume within the memory set aside
A suspended cell with a memory limit SHALL be resumed within what was set
aside for it, whatever other cells took meanwhile.

#### Scenario: Resumed beside a full machine
- **WHEN** a reserved root of 32 MiB holding 24 MiB is suspended, and resumed lazily while a cell without a limit holds all the memory it could take
- **THEN** it runs on with its memory, and another reserved root still takes all of its limit
