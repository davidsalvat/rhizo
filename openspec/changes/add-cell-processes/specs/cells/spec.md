# Spec Delta

## ADDED Requirements

### Requirement: Processes are cells
A process SHALL be a cell in the domain of the cell that made it, with its
own address space and threads. A cell SHALL be allowed to
make processes only when its creator allowed it, and its processes SHALL
be allowed too. How deep processes nest SHALL NOT be bounded by the depth
of the cell tree.

#### Scenario: A process in the tree
- **WHEN** a cell allowed processes forks
- **THEN** `rhizo ps --tree` shows the child under it as a process, with the number `getpid` returns in the child beside the one it has in the domain

#### Scenario: Nested processes
- **WHEN** a process forks a child that forks a child, 40 times over
- **THEN** every fork succeeds and each `getppid` is the number of the process that forked it

### Requirement: A crew shares files and network
A crew, a cell that is not a process and the processes that come from it,
SHALL share one file tree, one loopback network, and the open file
descriptions, offsets, pipes, sockets, `epoll` instances and event
counters that a fork passes on. Descriptor numbers, close-on-exec flags
and the working directory SHALL belong to each process.

#### Scenario: Shared output file
- **WHEN** a shell runs `{ echo a; /bin/echo b; echo c; } > out` and then `cat out`
- **THEN** it prints `a`, `b` and `c` on three lines, as on Linux

#### Scenario: Pipeline
- **WHEN** a shell runs `seq 1 100000 | grep 9 | wc -l` in a crew
- **THEN** it prints what it prints on Linux, and every pipe is gone after

### Requirement: The console of a crew
A process SHALL inherit descriptors 0, 1 and 2 as any other. What a process
writes to the console SHALL be the lead's output, in the order written across the
crew, and count against its bound as the lead's own. Input the host writes to
the lead SHALL go to whichever process reads it.

#### Scenario: Two processes print
- **WHEN** a lead and a process it made print in turn, each after the other
- **THEN** the lead's captured output holds all they printed, in that order

#### Scenario: A process reads the input
- **WHEN** a process reads descriptor 0 while the lead waits for it to end, and the host writes a line to the lead
- **THEN** the process reads the line
