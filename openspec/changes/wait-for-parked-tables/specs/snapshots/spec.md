## ADDED Requirements

### Requirement: Parked cells wait for memory for their tables
A parked cell that is to run while memory cannot hold its page tables SHALL
stay parked and try again until it can, whatever woke it, and SHALL then run on
as a cell woken live would. A cell with a memory limit SHALL get its tables from
what the limit set aside.

Such cells wait until memory is free. When only cells without a memory limit
are left to free it, and all of them wait, the host is who frees it, by ending
a cell.

#### Scenario: Its wait ends short of memory
- **WHEN** a parked cell's deadline passes, or a socket it waits on changes, while memory cannot hold its tables
- **THEN** it stays parked, and runs on by itself once memory can

#### Scenario: At its own limit
- **WHEN** a parked cell whose memory limit is what it holds is woken with memory full
- **THEN** it has its tables back and runs on

#### Scenario: Only a drop frees it
- **WHEN** a parked cell waits and the only memory that comes free is a program kept loaded that nobody uses any more
- **THEN** the program is dropped and the cell runs on

#### Scenario: Nothing but the host frees memory
- **WHEN** every cell without a memory limit is parked and refused its tables
- **THEN** a cell with a limit still wakes and serves, the host still lists and ends cells, and once it ends one that held enough the others go on by themselves

### Requirement: Tries for memory take turns
A cell refused its tables SHALL be given a time to try again, 10 ms later or
more and 100 us or more after the last time given to any cell. It SHALL NOT try
before that time. A try SHALL count as CPU time of the cell that tries. Tries
after the first SHALL drop the unused programs kept loaded once a second at
most.

#### Scenario: Many cells short of memory
- **WHEN** 400 parked cells are woken with memory full, and memory is given back later
- **THEN** each tries in its turn, at times 100 us apart, and all run on once there is memory

### Requirement: The console says that cells wait for memory
The kernel SHALL write on its console how many parked cells wait for memory for
their tables, and that ending a cell frees its memory: once a second at most,
and only when the number changed since the last line.

#### Scenario: One line for many tries
- **WHEN** 400 parked cells wait for memory through many tries
- **THEN** the console is told that 400 wait, and no more while they do
