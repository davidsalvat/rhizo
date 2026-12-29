## ADDED Requirements

### Requirement: Signals to a parked cell short of memory
A signal that a parked cell ignores or blocks SHALL leave it parked and waiting
for what it waited for, with the same deadline. One it handles SHALL be
delivered once memory holds the cell's page tables, and the cell SHALL wait on
until then. One whose default action ends the cell SHALL end it by that signal,
whether or not its tables fit. A wake-up by the
host that ends no deadline of its SHALL leave it parked and waiting too.

#### Scenario: A signal a cell ignores
- **WHEN** a cell parked as it waits for its input, on a futex or until a deadline is sent `SIGCHLD`, which it ignores, short of memory
- **THEN** it stays parked and waiting, and serves what it waited for once it comes

#### Scenario: A signal a cell handles
- **WHEN** the same cell is then sent a signal it has a handler for, still short of memory
- **THEN** it stays parked and waiting, and runs its handler once there is memory, with no other wake-up

#### Scenario: A signal that ends a parked cell
- **WHEN** the same cell is sent `SIGTERM` with its default action, short of memory
- **THEN** it ends by `SIGTERM`

#### Scenario: Woken by the host
- **WHEN** a cell parked as it waits for its input is woken by the host with no deadline to end, short of memory
- **THEN** it stays parked and waiting, and serves its input
