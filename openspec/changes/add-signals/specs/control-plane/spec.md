# Spec Delta

## ADDED Requirements

### Requirement: Signals from the host
`rhizo kill --signal NAME|NUMBER <id>` SHALL send that signal to the
cell, and with `--tree` to every running or suspended cell of its
subtree, and SHALL say which cells it was sent to and which suspended
ones hold it until they are resumed. `rhizo attach` SHALL send `SIGINT` on Ctrl-C and `SIGQUIT` on Ctrl-\ to the
attached cell's process group, SHALL detach on Ctrl-] and on no other
key, and its help SHALL name these keys.

#### Scenario: Detach
- **WHEN** an operator attached to a running cell presses Ctrl-]
- **THEN** `rhizo attach` exits, the terminal is restored, and the cell keeps running and receives no signal

#### Scenario: A suspended cell
- **WHEN** the host sends `SIGTERM` to a suspended cell, then resumes it
- **THEN** the reply says the signal is pending in that cell until it is resumed, and once resumed the cell ends by `SIGTERM`

#### Scenario: SIGKILL to a suspended parent of a subtree
- **WHEN** the host sends `SIGKILL` with `--tree` to a suspended cell with a running child
- **THEN** the suspended cell ends at once, the child gets it too, and the reply answers for both

#### Scenario: Ctrl-C
- **WHEN** an operator attached to a cell running a loop without a `SIGINT` handler presses Ctrl-C
- **THEN** the cell ends and `rhizo attach` prints that it was killed by `SIGINT`

### Requirement: Host signals to suspended cells
A suspended cell SHALL hold a signal from the host within the bounds of
a signal from another cell, until it is resumed, except `SIGKILL`,
which SHALL end it at once.

#### Scenario: SIGKILL to a suspended cell
- **WHEN** the host sends `SIGKILL` to a suspended cell
- **THEN** the cell ends at once, as `rhizo kill` ends it, and `rhizo ps` shows it killed

### Requirement: Signals from the host in the audit log
The audit log SHALL record each signal from the host: which signal, to
which cell, and whether it was sent, held or dropped; with `--tree`,
one record per request with the root and how many cells it was sent
to, held by and dropped for. Repeats of one record to one cell in one
second SHALL fold into one record with their count, as denials do.

#### Scenario: A subtree larger than the ring
- **WHEN** the host sends a signal with `--tree` to a subtree of more cells than the audit ring holds records of, then a tree request is denied
- **THEN** the log holds one record for the signal and the denial after it

#### Scenario: A flood of signals
- **WHEN** the host sends one cell the same signal a thousand times in one second
- **THEN** the log holds the first at once and one more record with the count of the others once that second is over

### Requirement: Signals in protocol version 10
Control protocol version 10 SHALL carry signals from the host: the
`kill` request SHALL carry the signal, and whether it goes to the
cell's process group, as one more byte, and `ended` SHALL carry the
signal that ended a cell as an optional trailing byte. Encoding a
`kill` with a signal for version 9 SHALL fail with a version error, and
an `ended` for version 9 SHALL never carry the byte.

#### Scenario: Version 9
- **WHEN** the host encodes a `kill` with a signal for a version-9 kernel
- **THEN** encoding fails with a version error, nothing is sent, and `rhizo kill --signal` says the kernel must be newer

#### Scenario: Frame without the byte
- **WHEN** the kernel decodes a `kill` without the signal byte
- **THEN** it kills the cell as before this change
