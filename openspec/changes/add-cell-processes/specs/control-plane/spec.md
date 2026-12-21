# Spec Delta

## ADDED Requirements

### Requirement: Families under the host
`rhizo run --procs` SHALL allow a cell processes, carried as an optional
trailing byte of `run` in protocol version 6 that a version-5 frame
cannot carry. Suspend, resume, save and load of a family root SHALL
cover its family; the same requests, `rhizo fork` and templates of a
process that is not a family root, or of a cell with live process
children, SHALL be refused with `EBUSY`.

#### Scenario: Half a family
- **WHEN** the host asks to suspend a process that is not a family root
- **THEN** it is refused with `EBUSY` and the family runs on

### Requirement: Ctrl-C to the process group
Ctrl-C and Ctrl-\ in `rhizo attach` SHALL reach only the cells of the
attached cell's subtree in its process group; Ctrl-] SHALL detach.

#### Scenario: Background job
- **WHEN** a shell attached with `rhizo attach` runs a command in a new session with `setsid` and another in the foreground, and the operator presses Ctrl-C
- **THEN** the foreground command ends by `SIGINT` and the one in the new session keeps running
