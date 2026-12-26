# Spec Delta

## ADDED Requirements

### Requirement: Cells allowed processes
`rhizo run --procs` SHALL allow a cell processes, in control protocol
version 18; an earlier version SHALL NOT be able to carry it. Memory,
sockets and descendants not given SHALL get bounded defaults, which the
answer and `rhizo ps` show: half the memory that could be promised then
(refused below 32 MiB), 128 sockets and 256 descendants. An explicit
`unlimited` for one of them SHALL be refused with the reason.

#### Scenario: Defaults
- **WHEN** `rhizo run --procs` starts a shell with no limit given
- **THEN** the cell can fork, and `rhizo ps` shows a bound for its memory, sockets and descendants

#### Scenario: Unlimited refused
- **WHEN** `rhizo run --procs` is given unlimited memory
- **THEN** it is refused with a message that names the limit, and no cell is made

### Requirement: Crews under the host
Suspend, resume, save, load and fork of a crew's lead SHALL cover the
whole crew, and a forked crew SHALL keep its processes' numbers in a
domain of its own, with the host as parent, limits reserved as a new
root's and no grant. The same requests for one process, and templates of a
crew that has processes, SHALL be refused with `EBUSY` and change nothing.
The host SHALL be able to signal and kill a single process.

#### Scenario: Half a crew
- **WHEN** the host asks to suspend, save or fork a process that is not the lead
- **THEN** it is refused with `EBUSY` and the crew runs on

#### Scenario: A forked crew
- **WHEN** a shell that keeps the number of a background job in `$!` is forked with its crew, and the copy runs `kill $!; wait $!`
- **THEN** the copy's job ends, the original's goes on

### Requirement: Ctrl-C to the process group
Ctrl-C and Ctrl-\ in `rhizo attach` SHALL reach only the processes of the
attached cell's crew in its process group; Ctrl-] SHALL detach.

#### Scenario: Background job
- **WHEN** a shell attached with `rhizo attach` runs a command in a new session with `setsid` and another in the foreground, and the operator presses Ctrl-C
- **THEN** the foreground command ends by `SIGINT` and the one in the new session keeps running
