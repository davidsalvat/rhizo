# Spec Delta

## MODIFIED Requirements

### Requirement: Handles and rights
A handle SHALL name one kernel object with rights: on a cell observe,
input, message, control and signal; on a channel endpoint send, receive
and carry; on a view read and write; on an accelerator infer, compute
and stats; on the kernel endpoint spawn, channel, derive, revoke and
narrow. A cell SHALL use handles only through
descriptors and entries of `/run/rhizo`; a handle's number, sent as
bytes, SHALL confer nothing.

#### Scenario: A number is not a handle
- **WHEN** a cell writes the descriptor number of its channel endpoint to another cell, which uses that number
- **THEN** the number names nothing or one of the receiver's own descriptors

## ADDED Requirements

### Requirement: The signal right
The signal right on a cell SHALL let its holder send that cell any
signal and nothing else, and SHALL be a flow to the cell under the
exposure check, derived, passed and revoked as any right.

#### Scenario: Signal right alone
- **WHEN** the host grants a cell a handle with only the signal right on a root of another domain
- **THEN** the cell can send that root `SIGTERM` with `pidfd_send_signal` on the handle's entry, and is refused when it writes input to it, observes it or asks to suspend it
