# Design: one answer for each turn, in order

Decided by the coordinator on 26 December 2026: this, and not a kernel that
goes on taking 64 turns and only holds back those whose answers do not fit.
One answer for each turn, in order, is a promise a program can use. An
`EAGAIN` that does not say which turn it refuses is not.

## D1. A turn is taken when it is sent

The kernel holds no turn. A session's turns stay in the queue of its
channel, and the kernel takes the oldest one when it can send it: the
session is open, its context is at the broker, no turn is in flight, and
the longest answer that turn may get has room in the cell's queue. It is the
same when the kernel answers a turn itself: one that is not a turn, one that
asks for more than an answer carries, one that does nothing, or one that
fails with the connection.

- **The room is kept because nobody can take it.** The queue of answers is
  written only from the other end of the channel, which the kernel holds for
  the session: no cell has a grant on it, and it cannot be passed on. The
  kernel writes only answers, one for each turn it took, and takes no turn
  while one is unanswered. What the cell does with its own end only makes
  room.
- **A copy after a fork** has a channel of its own with both queues as they
  were, and gets the answer in flight too: what had room in the source's
  queue has it in the copy's. A loaded cell has the queues its snapshot
  kept.
- **The longest answer** of a turn is one function of its `max`: 4 bytes and
  4 for each token, or 4 for a failure. It is what the gate asks room for
  and what the broker's tokens are checked against. More is garbage from the
  broker, as any other: the connection ends, and the turn fails with `EIO`.
  An answer the broker sends in parts reaches the cell as one.
- **An empty queue has room for any answer**, so a cell that reads always
  goes on.
- If an answer cannot be queued all the same, because the kernel has no
  memory for it, the session ends: the cell reads what it had, then end of
  file. It never waits for an answer that was lost.

## D2. When it looks again

- An answer sent frees its session, and the kernel sends the turn behind it
  in the same look at the card.
- A turn that waits for room is looked at as soon as the cell reads an
  answer: a read from a session with turns queued asks for the kernel as a
  turn sent does. It needs no card and no timer.
- A session that waits costs one test of the room at each poll, whatever its
  queue holds. It is not in flight, so it does not make the kernel poll more
  often.

## D3. What fails with the connection

The turn in flight fails, in the room it had. The turns queued at that time
fail too, as before, each as soon as its failure has room; those sent later
do not. A session that cannot be opened (no broker, no such model, a handle
that is gone) fails all its turns this way.

## D4. Suspended, copied, closed

- A snapshot keeps the queues as they are, and a failure for the turn in
  flight in the room of its answer. Nothing is left out for lack of room.
- A cell whose send waits is ended, suspended, resumed and copied as one
  that waits on any channel. If its handle is revoked, the send fails with
  `EPIPE`.

## D5. What a program must do

Read its answers. One that sends and never reads stops at its send after 64
turns answered and 64 queued, or fewer if they are long. One that must not
wait sends without blocking, and `poll` says when it may write.
