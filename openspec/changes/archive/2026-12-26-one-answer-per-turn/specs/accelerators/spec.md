# Spec Delta

## ADDED Requirements

### Requirement: One answer for each turn, in order
Each turn a cell sends on a model session SHALL get one answer or one
failure, in the order the turns were sent, however late the cell reads them.
The kernel SHALL take a turn only when the longest answer it may get has
room in the cell's queue. A cell that reads no answers SHALL stop at its
send, which waits or fails with `EAGAIN` as on any channel, once the queues
of its answers and of its turns are full; `poll` SHALL say when it may write
again. It SHALL hold up no other cell.

#### Scenario: Answers that do not fit together
- **WHEN** a cell sends five turns for the longest answer and reads after the last
- **THEN** it reads the five answers whole

#### Scenario: A cell that reads no answers
- **WHEN** a cell sends turns without reading until its queue takes no more, and then reads, or is copied, or is suspended, saved and loaded, and then reads
- **THEN** it reads one answer for each turn it sent, in order

#### Scenario: The broker goes with turns waiting
- **WHEN** the connection to the broker ends while queued turns wait for room
- **THEN** each of them fails with `EIO`, after the answers that came before, and a turn sent later is answered

#### Scenario: A cell that never reads
- **WHEN** a cell sends turns for ever and reads nothing
- **THEN** another cell's turns are answered, and the first can be suspended, resumed and ended, and its send fails with `EPIPE` once its handle is revoked

#### Scenario: A broker that says too much
- **WHEN** the broker answers a turn with more tokens than it asked for
- **THEN** the turn fails with `EIO`, the connection ends, and the next turn is answered on a new one
