# linux-abi

## ADDED Requirements

### Requirement: Advice on memory known to be zero
On x86_64 the kernel SHALL find out which pages of a template's anonymous
memory hold only zeros, after the freeze or the load, while no cell waits for a
CPU, and `madvise` with `MADV_DONTNEED` in a copy made afterwards SHALL not
read those the copy has not written. What the copy reads after the call SHALL
be zero, whether or not the kernel had found out.

#### Scenario: A thread ends in a copy
- **WHEN** a program with a thread stack of 8 MiB is frozen, the host has been idle for long enough, and a thread runs and ends on that stack in a copy
- **THEN** the kernel reads less than a third of the stack

#### Scenario: A page written since
- **WHEN** a copy writes to a page known to be zero and then gives the advice on it
- **THEN** the page reads zero

#### Scenario: Copies made meanwhile
- **WHEN** copies are made, write to that memory and end on other CPUs while the kernel is finding out
- **THEN** each reads its own bytes, and zeros where it gave memory up, and all memory comes back

#### Scenario: The template is dropped meanwhile
- **WHEN** a template is dropped before the kernel has looked at all of it
- **THEN** the other templates are still looked at, and all memory comes back
