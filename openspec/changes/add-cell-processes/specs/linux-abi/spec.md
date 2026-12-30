# Spec Delta

## ADDED Requirements

### Requirement: Starting a program in place
`execve`, and `execveat` with `AT_FDCWD` or an empty path and
`AT_EMPTY_PATH`, SHALL replace the calling cell's program with one from
its files: an ELF file with its interpreter, or a `#!` script with one
interpreter line. The call SHALL need no permission. The cell SHALL keep
its number, the descriptors not marked close-on-exec, its signal mask,
pending and ignored signals and timer; handlers SHALL return to default.

#### Scenario: Script
- **WHEN** a cell runs `execve` of an executable `#!/bin/sh` script in its files with two arguments
- **THEN** the shell runs the script with those arguments, and the cell keeps its number

#### Scenario: Several threads
- **WHEN** one of the four threads of a cell calls `execve` with success
- **THEN** the other three end and the new program runs with one thread

### Requirement: No execute permission
Files keep no permission bits, so `execve` SHALL look at none: a file that is no
program SHALL give `ENOEXEC`, also where Linux gives `EACCES` for one nobody may
execute.

#### Scenario: A file that is no program
- **WHEN** a cell calls `execve` of a text file without a `#!` line
- **THEN** the call returns `ENOEXEC`

### Requirement: The new program's own file
After `execve`, `/proc/self/exe` SHALL be the file the new program was loaded
from, held as the first one was, and none if that file changed during the load
or a descriptor may write to it.

#### Scenario: The program's own file
- **WHEN** a cell starts another program and that one opens `/proc/self/exe`
- **THEN** it reads the new program's file, which cannot be written, and the old program's file can

### Requirement: Nothing of the old program is left
A program started by `execve` SHALL find its registers, vector and x87 state,
flags and thread pointer as in a new cell, and no address SHALL read what the
old program had there. The cell SHALL keep its handles, limits, egress and the
mark that it may hold a secret.

#### Scenario: Registers
- **WHEN** a program fills every register it can set and starts another that prints them first thing
- **THEN** the second prints what it prints as the first program of a cell

#### Scenario: Same address, other bytes
- **WHEN** a program reads an address and starts another whose file has other bytes there
- **THEN** the second reads its own bytes, on every CPU it runs on

### Requirement: A failed start changes nothing
An `execve` that fails SHALL return its error with the old program whole
and going on, all its threads and descriptors included.

#### Scenario: Missing program
- **WHEN** a cell calls `execve` of a path that does not exist
- **THEN** the call returns `ENOENT` and the program goes on

#### Scenario: No memory for the new program
- **WHEN** a cell near its memory limit calls `execve` of a program that does not fit beside it
- **THEN** the call returns `ENOMEM`, the old program goes on, and the cell holds what it held before

### Requirement: Loading gives the CPU back
`execve` SHALL load a program in pieces, and give the CPU back between two
when the cell's slice is over or the host waits for the cell. A suspend or
a copy in the middle SHALL find the old program, whose call starts again.

#### Scenario: A large program next to another cell
- **WHEN** a cell starts a program that takes several slices to load, on one CPU with another cell that wants to run
- **THEN** the other cell runs before the load is over

### Requirement: Closing descriptor ranges
`close_range` SHALL close the caller's descriptors in a range, or mark
them close-on-exec with `CLOSE_RANGE_CLOEXEC`, as on Linux.

#### Scenario: A range closed
- **WHEN** a program that holds descriptors 3 to 50 calls `close_range(3, ~0U, 0)`
- **THEN** only descriptors 0 to 2 are open

### Requirement: Process children
In a cell allowed processes, `fork`, `vfork`, `clone` without `CLONE_VM`
and `clone3` with the same flags SHALL make a process of the caller's
crew: a copy-on-write copy holding only the calling thread, whose
identifier is the child's number, which the parent receives and the
child reads as 0. `CLONE_CHILD_SETTID`, `CLONE_CHILD_CLEARTID`,
`CLONE_PARENT_SETTID`, `CLONE_SETTLS`, a stack and the exit signal SHALL
behave as on Linux. A signal with a handler SHALL NOT interrupt the call.

#### Scenario: Fork
- **WHEN** a C program forks, the child writes to a variable and exits with 3, and the parent waits for it and prints the variable and the status
- **THEN** it prints what it prints on Linux: the parent's value and status 3

#### Scenario: A signal during a fork
- **WHEN** a process with a `SIGALRM` handler and a timer that fires all the time forks 100 times
- **THEN** every call returns a child's number, none returns `EINTR`, and 100 children are reaped

### Requirement: vfork as a copy
`vfork`, and `clone` with `CLONE_VM | CLONE_VFORK`, SHALL make the same
copy as `fork`, and the parent's calling thread SHALL wait until the
child calls `execve` with success or ends. The child's writes before then
SHALL stay in the child.

#### Scenario: posix_spawn
- **WHEN** a static glibc program calls `posix_spawn` of a program that prints its arguments, and waits for it
- **THEN** the child's output appears, `posix_spawn` returned 0 and the status is the child's

### Requirement: Waiting for children
`wait4` SHALL wait for the end of a process child (a given one, any, or
one of a process group), with `WNOHANG`, the status as Linux encodes an
exit or a signal, and the child's CPU time in `rusage`; with no matching
child it SHALL return `ECHILD`. Each ended child SHALL be reported once,
and not at all when the parent ignores `SIGCHLD` or set `SA_NOCLDWAIT`.

#### Scenario: Status of a signal
- **WHEN** a parent's child is ended by `SIGTERM` and the parent calls `wait4` for it
- **THEN** `WIFSIGNALED` holds with `WTERMSIG` 15, and a second `wait4` returns `ECHILD`

### Requirement: Exit signal
When a process ends, its parent SHALL receive the exit signal it was made
with (`SIGCHLD` for `fork`), and a parent's thread waiting in `wait4`
SHALL be woken.

#### Scenario: SIGCHLD handler
- **WHEN** a parent with a `SIGCHLD` handler sleeps while its child exits
- **THEN** the handler runs, the sleep returns `EINTR`, and `wait4` with `WNOHANG` returns the child

### Requirement: Numbers of a crew
In a cell allowed processes, `getpid` SHALL return 1, and in the processes
that come from it the numbers from 2 up in the order they are made. No
number SHALL be used again: once 2^31 - 1 was given, `fork` SHALL fail with
`EAGAIN`. They SHALL hold while the process lives, whatever domain the
crew is moved to.
A cell not allowed processes SHALL keep the identifier it
has in its domain.

#### Scenario: A crew that moves
- **WHEN** a lead with two processes, which is a child cell, is promoted because its parent ends
- **THEN** each of the three reads from `getpid` what it read before, and the lead reaps both by the numbers `fork` gave it

#### Scenario: A cell without processes
- **WHEN** a child cell that is not allowed processes calls `getpid` beside a crew
- **THEN** it reads its identifier in the domain

### Requirement: A copied crew answers new numbers
In a copy of a crew (a fork by the host, a copy of a template, a load of a
file) each process SHALL keep the number it is known by, and its `getpid`
alone SHALL return one that no process of the crew it comes from, nor of
those that one was copied from, had until then. `kill` and `tgkill` SHALL
take either. A suspend and resume SHALL change neither.

#### Scenario: A copy draws its own random numbers
- **WHEN** a lead that has drawn random bytes from OpenSSL is copied twice from one template, and one copy is copied again
- **THEN** the next bytes of the source and of each copy all differ, and `raise` and `kill $!` work in every copy

### Requirement: Parents of processes
`getppid` SHALL return the parent's number for a process and 0 for any
other cell. When a process ends, the crew's lead SHALL become the parent
of its children, live or ended, in the same step, whatever their number.
The end of the lead SHALL end every process of its crew.

#### Scenario: Orphan
- **WHEN** a shell started as a lead runs `sh -c 'sleep 1 & echo $!'` and the inner shell exits
- **THEN** `sleep` keeps running, its `getppid` is the lead's number, and the lead's `wait4` reaps it

#### Scenario: Orphans of a full crew
- **WHEN** a crew holds as many processes as its limit allows and one with children ends
- **THEN** each of its children has the lead as parent and is reported to it once

### Requirement: Process groups and sessions
`setpgid`, `getpgid`, `getpgrp`, `setsid` and `getsid` SHALL behave as
on Linux among the processes of one crew, `wait4` SHALL accept 0 and
negative numbers for groups, and no descriptor SHALL be a controlling
terminal: `TIOCGPGRP`, `TIOCSPGRP` and `TIOCSCTTY` SHALL return `ENOTTY`.

#### Scenario: Group kill
- **WHEN** a process puts two children in a new group with `setpgid` and calls `kill(-pgid, SIGTERM)`
- **THEN** both children end by `SIGTERM` and the caller does not

### Requirement: Signals within a crew
Any process of a crew, its lead included, SHALL be able to signal any
other by number. In a crew, `kill` SHALL reach with 0 the caller's group,
with `-pgid` that group of the crew, and with -1 every process of the
crew but the caller and the lead. No number SHALL reach a cell that is no
process of the crew, and one that names none SHALL give `ESRCH`.

#### Scenario: A subshell signals its shell
- **WHEN** a shell with a trap for `SIGUSR1` runs `(kill -USR1 $$)`
- **THEN** the trap runs, as on Linux

#### Scenario: Every process
- **WHEN** one of four processes under a lead calls `kill(-1, SIGTERM)`
- **THEN** the other three end by `SIGTERM`, and the caller, the lead and the cells below it go on
