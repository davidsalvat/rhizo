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
before that time. A try SHALL count as CPU time of the cell that tries. A try
SHALL drop of the unused programs kept loaded only what makes up for all that
the cell lacks. Those after the first SHALL look for that in vain once a second
at most, whichever cells try, but for a cell that lacks no more than the last
look found.

#### Scenario: Many cells short of memory
- **WHEN** 400 parked cells are woken with memory full, and memory is given back later
- **THEN** each tries in its turn, at times 100 us apart, and all run on once there is memory

#### Scenario: Others load programs meanwhile
- **WHEN** cells wait with memory full, and others load programs again and again, none of which makes up for what a waiting cell lacks
- **THEN** what is kept loaded is looked through in vain once a second, a cell with a limit runs on beside them, and once what is kept makes up for two that wait, one is served and the other at its next try, not a second later

### Requirement: The console says that cells wait for memory
The kernel SHALL write on its console how many parked cells wait for memory for
their tables, and that ending a cell frees its memory: once a second at most,
and only when the number changed since the last line.

#### Scenario: One line for many tries
- **WHEN** 400 parked cells wait for memory through many tries
- **THEN** the console is told that 400 wait, and no more while they do
