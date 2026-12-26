## ADDED Requirements

### Requirement: Long system calls give up the CPU

A system call whose work grows with an argument SHALL give up its CPU,
within a bounded amount of work, once the host asks for its cell or its time
slice is over, and only then. The program SHALL see one call, whole, with no
signal handler running in the middle. No other thread's system call or page
fault SHALL take effect in the middle of a memory call, or of a read or
write at a descriptor's own offset that waits for no disk.

#### Scenario: The host asks during a long call
- **WHEN** a cell fills 32 MiB with one `getrandom` on one CPU while the host, on another, answers its requests and those of others
- **THEN** no request waits 5 ms for that call, and the call returns 33,554,432

#### Scenario: Other cells on one CPU
- **WHEN** a cell makes long calls one after another, next to a cell that computes, on one CPU
- **THEN** the second gets its slices as next to a cell that computes

#### Scenario: Memory mapped behind a cut unmapping
- **WHEN** a `munmap` gives up its CPU half way and another thread asks to map memory in the part already unmapped
- **THEN** that thread's call takes effect after the `munmap`, and its memory stays

#### Scenario: Two threads read on one descriptor
- **WHEN** a `read` of 4 MiB gives up its CPU half way and another thread reads on the same descriptor
- **THEN** each gets a part of the file without a gap, one after the other

#### Scenario: A long print
- **WHEN** a cell prints one buffer 1,024 times with one `writev`, next to a cell that computes, on one CPU
- **THEN** the second gets its slices as next to a cell that computes, and the output is whole

#### Scenario: A cell copied in the middle
- **WHEN** a cell is copied, live or as a template, between two pieces of a `getrandom` of 16 MiB
- **THEN** the call fills 16 MiB in the cell and in each copy, and no 16 KiB piece of one is in another

#### Scenario: A cell saved in the middle
- **WHEN** a cell is suspended, loaded and copied between two pieces of a long call
- **THEN** the call ends with its whole result in each of them

### Requirement: Pieces of a long write

A `write` or `writev` to a file, cut between two pieces, SHALL keep the other
threads of its cell from writing between them, unless it waits for a disk.
The bytes of other writers MAY come between the pieces of a print of more
than 4 KiB or a `pwrite64` of more than 64 KiB, and those of other cells
between the pieces of any write to a file they share. Each piece SHALL be
written once.

#### Scenario: Two threads append to one file
- **WHEN** two threads of a cell each append 1 MiB to one file with one `write`, through descriptors of their own, and both are cut
- **THEN** the file holds one after the other, not mixed
