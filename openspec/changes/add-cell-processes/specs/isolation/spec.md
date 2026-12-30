# Spec Delta

## ADDED Requirements

### Requirement: A crew is one party
The kernel SHALL keep the memory of each process of a crew apart from the
others', and SHALL promise no other isolation between them: they share
files, budget, handles and the right to signal each other. A crew as a
whole SHALL be isolated as one cell is.

#### Scenario: Memory of a process
- **WHEN** a process writes to every page it holds after a fork
- **THEN** no other process of its crew sees a change

### Requirement: Processes stay in their crew
In a crew, `wait4`, `setpgid`, `getpgid`, `getsid`, `kill` and `tgkill` SHALL
reach only the caller's crew, and every number that names no process of it
SHALL be answered as if no cell had it. No process SHALL be made in another domain.

#### Scenario: Numbers of others
- **WHEN** a process in each of two crews of one domain, and one in another domain, call `kill`, `wait4`, `setpgid`, `getpgid` and `getsid` on every number from 1 to 1000
- **THEN** only their own crew answers, not the cells below its lead either, and nothing outside it changes

### Requirement: Bounded processes
A crew SHALL never hold more processes, ended ones not reaped included,
nor more memory or sockets than its lead's limits, copies of pages its
processes share included, and SHALL pass its limit of CPU time by at most
one slice for each CPU. A process clone past them SHALL fail with `EAGAIN`
or `ENOMEM` and change nothing else.

A memory limit set below what a crew uses SHALL be refused, and nothing
change. (Another cell takes such a limit: it keeps what it has and takes
nothing more.)

#### Scenario: A limit below what a crew uses
- **WHEN** the host, or the cell above it, gives a lead a memory limit below what its crew uses
- **THEN** the request is refused, and the limits in the tree and what is set aside are as before

#### Scenario: Fork bomb in a crew
- **WHEN** a lead limited to 8 descendants and 64 MiB forks without end from every process, next to a cell of another domain
- **THEN** at most 8 processes exist, the rest are refused with `EAGAIN`, the other cell runs undisturbed, and every frame comes back after the lead is killed

#### Scenario: Shared pages written by all
- **WHEN** a process holding 40 MiB in a crew of 64 MiB forks and both write every page
- **THEN** the crew never holds more than 64 MiB, and the process refused a page ends as a cell at its limit does

### Requirement: Open files of a crew
The descriptors its lead may have SHALL bound the files a crew of several
processes has open, however many descriptors name one: one more SHALL fail with
`ENFILE`. They SHALL bound each process's descriptors too, past which it gets
`EMFILE`. A cell of one process SHALL meet only the second.

#### Scenario: Files of a crew
- **WHEN** three processes of a crew that may have 16 descriptors open files until refused
- **THEN** they have 16 open files between them and each gets `ENFILE`, each may still duplicate a descriptor, and a file one of them closes leaves room for another's

### Requirement: Hostile process calls
Process calls with any flags, stacks and argument blocks, and `execve` of
any file, SHALL return a value or an errno, and SHALL leave the kernel
and other cells unchanged.

#### Scenario: Clone flags fuzzed
- **WHEN** a process makes 20000 `clone` and `clone3` calls from a fixed-seed generator next to another cell
- **THEN** every result is a number or an errno, both cells finish, and every frame comes back

#### Scenario: Hostile programs
- **WHEN** a cell calls `execve` of malformed ELF files, of a script whose interpreter is a script, and of a file another process rewrites meanwhile
- **THEN** each call returns its error with the program going on, or starts the file as it was at the call
