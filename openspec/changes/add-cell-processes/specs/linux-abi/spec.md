# Spec Delta

## ADDED Requirements

### Requirement: Process children
In a cell allowed processes, `fork`, `vfork`, `clone` without `CLONE_VM`
and `clone3` with the same flags SHALL make a child cell in the caller's
domain: a copy-on-write copy holding only the calling thread, whose
identifier is the child's number, which the parent receives and the
child reads 0. `CLONE_CHILD_SETTID`, `CLONE_CHILD_CLEARTID`,
`CLONE_PARENT_SETTID`, `CLONE_SETTLS`, a stack and the exit signal SHALL
behave as on Linux.

#### Scenario: Fork
- **WHEN** a C program forks, the child writes to a variable and exits with 3, and the parent waits for it and prints the variable and the status
- **THEN** it prints what it prints on Linux: the parent's value and status 3

### Requirement: vfork as a copy
`vfork`, and `clone` with `CLONE_VM | CLONE_VFORK`, SHALL make the same
copy as `fork`, and the parent's calling thread SHALL wait until the
child calls `execve` or ends. The child's writes before then SHALL stay
in the child.

#### Scenario: posix_spawn
- **WHEN** a static glibc program calls `posix_spawn` of a program that prints its arguments, and waits for it
- **THEN** the child's output appears, `posix_spawn` returned 0 and the status is the child's

### Requirement: Starting a program in place
`execve` SHALL replace the calling cell's program with one from its
files (an ELF file with its interpreter, or a `#!` script with one
interpreter line), keeping its number, parent, descriptors not marked
close-on-exec, signal mask, pending signals, ignored signals and timer;
other threads SHALL end and handlers return to default. On failure the
call SHALL return the error and the old program go on.

#### Scenario: Script
- **WHEN** a process runs `execve` of an executable `#!/bin/sh` script in its files with two arguments
- **THEN** the shell runs the script with those arguments, and the process keeps its number

#### Scenario: Missing program
- **WHEN** a process calls `execve` of a path that does not exist
- **THEN** the call returns `ENOENT` and the process goes on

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
When a process child ends, its parent SHALL receive the child's exit
signal (`SIGCHLD` for `fork`), and a parent's thread waiting in `wait4`
SHALL be woken.

#### Scenario: SIGCHLD handler
- **WHEN** a parent with a `SIGCHLD` handler sleeps while its child exits
- **THEN** the handler runs, the sleep returns `EINTR`, and `wait4` with `WNOHANG` returns the child

### Requirement: Parents of processes
`getppid` SHALL return the parent's number for a process and 0 for a
root. A process whose parent ends SHALL become a child of its family
root, which reaps it; the end of a family root SHALL end every process
of its family.

#### Scenario: Orphan
- **WHEN** a shell started as a family root runs `sh -c 'sleep 1 & echo $!'` and the inner shell exits
- **THEN** `sleep` keeps running, its `getppid` is the family root's number, and the root's `wait4` reaps it

### Requirement: Process groups and sessions
`setpgid`, `getpgid`, `getpgrp`, `setsid` and `getsid` SHALL behave as
on Linux among the processes of one family, `kill` and `wait4` SHALL
accept 0 and negative numbers for groups, and no descriptor SHALL be a
controlling terminal: `TIOCGPGRP`, `TIOCSPGRP` and `TIOCSCTTY` SHALL
return `ENOTTY`.

#### Scenario: Group kill
- **WHEN** a process puts two children in a new group with `setpgid` and calls `kill(-pgid, SIGTERM)`
- **THEN** both children end by `SIGTERM` and the caller does not

### Requirement: Closing descriptor ranges
`close_range` SHALL close the caller's descriptors in a range, or mark
them close-on-exec with `CLOSE_RANGE_CLOEXEC`, as on Linux.

#### Scenario: subprocess closes descriptors
- **WHEN** CPython's `subprocess.run` starts a program with `close_fds=True` while the parent holds descriptors 3 to 50
- **THEN** the program sees only descriptors 0 to 2 open
