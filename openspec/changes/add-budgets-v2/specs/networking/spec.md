## ADDED Requirements

### Requirement: Network budget on the card
Over any interval of length `T`, the sockets charging one network
budget SHALL move at most its depth (a tenth of a second of its rate, at
least 1,500 bytes) plus its rate times `T` bytes through the network
card in each direction, `smoltcp`'s own acknowledgements and
retransmissions not counted, plus what a datagram larger than the depth
owes (it passes on a full allowance). Loopback, Unix sockets and channels SHALL
never be charged.

#### Scenario: Rate held
- **WHEN** a cell with a budget of 1 MiB/s sends 2 MiB to the host's echo server and reads it back
- **THEN** it takes at least 1.9 s, and a cell without a budget beside it is not slowed

#### Scenario: Loopback not charged
- **WHEN** a cell with a budget of 1 KiB/s moves 1 MiB over its loopback network
- **THEN** it is not slowed

#### Scenario: A budget lowered above a cell that shares it
- **WHEN** the host lowers the budget of a cell whose descendant shares it
- **THEN** once the request is answered, the descendant's calls charge the new budget, with no more allowance than its depth

### Requirement: Waiting for the network budget
A write or read through the card with no allowance left SHALL block, or
fail with `EAGAIN` on a non-blocking socket; a stream whose peer closed
SHALL still report end of file, and a datagram SHALL be sent or
received whole. The allowance SHALL be refilled with time passed in
when the card is polled, waking the sockets that waited for it.

#### Scenario: Non-blocking write
- **WHEN** a cell whose budget's allowance is spent writes to a non-blocking TCP socket through the card
- **THEN** the write fails with `EAGAIN`, and a write after the refill succeeds

### Requirement: Connections budget on the card
A TCP `connect` through the card while the budget's connections are all
open SHALL fail with `ENOBUFS`, whether the socket blocks or not.

#### Scenario: Connections held
- **WHEN** a cell with a budget of 2 connections opens a third TCP connection through the card while two are open
- **THEN** the third fails with `ENOBUFS`, and succeeds once one of the two is closed
