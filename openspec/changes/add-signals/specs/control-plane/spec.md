# Spec Delta

## ADDED Requirements

### Requirement: Signals from the host
`rhizo kill --signal NAME|NUMBER <id>` SHALL send that signal to the
cell, and with `--tree` to every live cell of its subtree. `rhizo
attach` SHALL send `SIGINT` on Ctrl-C and `SIGQUIT` on Ctrl-\ to the
attached cell's process group, SHALL detach on Ctrl-] and on no other
key, and its help SHALL name these keys.

#### Scenario: Detach
- **WHEN** an operator attached to a running cell presses Ctrl-]
- **THEN** `rhizo attach` exits, the terminal is restored, and the cell keeps running and receives no signal

#### Scenario: Ctrl-C
- **WHEN** an operator attached to a cell running a loop without a `SIGINT` handler presses Ctrl-C
- **THEN** the cell ends and `rhizo attach` prints that it was killed by `SIGINT`

### Requirement: Signals in protocol version 6
The control protocol SHALL stay at version 6: the `kill` request SHALL
carry the signal, and whether it goes to the cell's process group, as
an optional trailing byte, `ended` SHALL carry the
signal that ended a cell as an optional trailing byte, and encoding
either for version 5 SHALL fail with a version error.

#### Scenario: Version 5
- **WHEN** the host encodes a `kill` with a signal for a version-5 kernel
- **THEN** encoding fails with a version error and nothing is sent

#### Scenario: Frame without the byte
- **WHEN** the kernel decodes a version-6 `kill` without the trailing byte
- **THEN** it kills the cell as before this change
