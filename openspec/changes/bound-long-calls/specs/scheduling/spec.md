## ADDED Requirements

### Requirement: Long system calls give up the CPU

A system call whose work grows with an argument SHALL give up its CPU,
within a bounded amount of work, once the host asks for its cell or its
time slice is over, and SHALL go on when the cell runs again. The program
SHALL see one call, with its whole result and no signal handler running in
the middle. Memory calls, and reads and writes at a descriptor's own offset,
SHALL NOT let another thread's system call or page fault take effect in the
middle. A call that nobody waits for SHALL NOT be cut.

#### Scenario: The host asks during a long call
- **WHEN** a cell fills 32 MiB with one `getrandom` while the host answers its requests and those of others
- **THEN** no request waits 5 ms for that call, and the call returns 33,554,432

#### Scenario: Other cells on one CPU
- **WHEN** a cell makes long calls one after another, next to a cell that computes, on one CPU
- **THEN** the second gets its slices as next to a cell that computes

#### Scenario: Memory mapped behind a cut unmapping
- **WHEN** a `munmap` gives up its CPU half way and another thread asks to map memory in the part already unmapped
- **THEN** that thread's call takes effect after the `munmap`, and its memory stays

#### Scenario: A cell saved in the middle
- **WHEN** a cell is suspended, loaded and copied between two pieces of a long call
- **THEN** the call ends with its whole result in each of them
