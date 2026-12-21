# Spec Delta

## ADDED Requirements

### Requirement: Signal state is cell state
A cell's signal actions, masks, pending and queued signals, alternate
stacks and timer SHALL be plain data of the cell, kept by suspend,
resume, snapshot files, fork and template copies, except that queued
signals stay with a fork's source and a template copy's timer is due at
once. A cell that never uses signals SHALL hold no signal state.

#### Scenario: Pending signal across suspend
- **WHEN** a cell blocks `SIGUSR1`, receives it, is suspended, resumed and unblocks it
- **THEN** its handler runs once with the `siginfo_t` it was sent with

#### Scenario: Handlers in a fork
- **WHEN** a cell with a `SIGUSR1` handler is forked by the host and each copy raises `SIGUSR1`
- **THEN** the handler runs in each copy

### Requirement: Ending by a signal
A cell ended by a signal's default action SHALL be reported to the host
and to its observers as killed or, for a fault, as faulted, with the
signal's number.

#### Scenario: Killed by SIGINT
- **WHEN** a cell without a handler for `SIGINT` is sent one by the host
- **THEN** `rhizo attach` prints that it was killed by `SIGINT`
