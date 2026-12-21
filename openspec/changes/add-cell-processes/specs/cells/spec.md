# Spec Delta

## ADDED Requirements

### Requirement: Processes are child cells
A process SHALL be a cell: a child of the cell that made it, in its
domain, numbered there, with its own address space, threads and quotas
enforcement, run and isolated as any cell. A cell SHALL be allowed to
make processes only when its creator allowed it, and its process
children SHALL be allowed too.

#### Scenario: A process in the tree
- **WHEN** a cell allowed processes forks
- **THEN** `rhizo ps --tree` shows the child under it as a process, with the number `getpid` returns in the child

### Requirement: A family shares a machine
A family, a cell that is not a process and its process descendants,
SHALL share one file tree (all but `/run/rhizo`), one loopback network,
and the open file descriptions, pipes and sockets a fork passes on; it
SHALL NOT share `epoll` instances, event counters or handles, of which a
process child gets copies or nothing.

#### Scenario: Shared output file
- **WHEN** a shell runs `{ echo a; /bin/echo b; echo c; } > out` and then `cat out`
- **THEN** it prints `a`, `b` and `c` on three lines, as on Linux

#### Scenario: Pipeline
- **WHEN** a shell runs `seq 1 100000 | grep 9 | wc -l` in a family
- **THEN** it prints what it prints on Linux, and every pipe is gone after
