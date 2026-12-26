# One answer for each turn, in order

## Why

A cell may send several turns on a model session before it reads an
answer. The kernel took up to 64 of them from the cell's queue, and kept no
room for their answers. An answer that found the queue full was dropped and
the cell was not told (#687): four of the longest answers fill it, so the
fifth of five small turns left its cell waiting for ever. A turn past the 64
was answered `EAGAIN`, which could come before the answers of earlier turns
and did not say which turn it refused.

## What Changes

- Each turn gets one answer or one failure, in the order they were sent.
- A turn stays in the cell's queue until its longest answer has room.
- **BREAKING for a cell that sends without reading:** `EAGAIN` as an answer
  goes. Once the queues of its answers and of its turns are full, its send
  waits, or fails with `EAGAIN` if it does not block, as on any channel. A
  program with one thread that never reads waits there for ever.
- The turns behind an answered one go to the broker in the same look at the
  card, not in the next.
- An answer with more tokens than its turn asked for is garbage from the
  broker, which ends the connection.

## Impact

- `kernel/src/cell/accel.rs`, `rhizo-net` (sessions the kernel holds),
  `rhizo-cap` (whether a queue takes a message).
- The formats of snapshots and of the link do not change.
- The design of `add-accelerators` said that a program with no more than 64
  turns unanswered loses no answer; it is corrected here.
