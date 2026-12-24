# Spec Delta

## ADDED Requirements

### Requirement: Signal state is cell state
A cell's signal actions, masks, pending and queued signals, alternate
stacks and timer SHALL be plain data of the cell, kept by suspend,
resume, snapshot files, fork and template copies, except that a signal
pending or queued, with its `siginfo_t`, stays with the cell it was sent
to and not with its fork or template copies, and a template copy's timer
is due at once. A cell that never uses signals SHALL hold no signal
state.

#### Scenario: Pending signal across suspend
- **WHEN** a cell blocks `SIGUSR1`, receives it, is suspended, resumed and unblocks it
- **THEN** its handler runs once with the `siginfo_t` it was sent with

#### Scenario: A pending signal and a fork
- **WHEN** a cell with a handler and a blocked `SIGUSR1` pending is forked, or frozen into a template and copied, and source and copies unblock it
- **THEN** the handler runs once, in the source, and never in a copy

#### Scenario: A timer across a suspend
- **WHEN** a cell waiting in `pause` for its `SIGALRM` is suspended and resumed
- **THEN** its handler runs once the time left at the suspend has passed, and `pause` returns `EINTR`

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
