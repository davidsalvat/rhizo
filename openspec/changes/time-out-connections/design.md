# Design

## D1. The card counts the time a connection takes to open

`smoltcp` closes a connection nobody answers, but not in a way that can be
used: it looks the same as a refusal, and if the address has no hardware
address, `poll` does not even report a change.

`Net` keeps when each connection still opening is given up, from the first
poll of the card after its start (the 20 s of `smoltcp`, which start no
earlier, so `Net` is always first). It aborts it, marks it timed out and
wakes its waiters. The card keeps the earliest of these times, so a poll
costs one comparison, and looks at the sockets only when a connection was
started or one is due.

The time is also what a poll says it wants to be called again for, so a CPU
that sleeps until the card wants it wakes in time. (While a cell has a
socket on the card the kernel looks at the card far more often than that:
the card gives no interrupts. This change does not alter it.)

**Why 20 s.** Linux takes about two minutes by default (six retries). The
20 s are the card's timeout for everything unanswered since the first
version, and stay: agents call services, where 20 s without an answer
already means that nobody is there, and each connection that waits holds
128 KiB. A program that wants less sets its own timeout
as on Linux; `TCP_SYNCNT` and `TCP_USER_TIMEOUT` are not read.

A connection that opened keeps `smoltcp`'s timeout for unacknowledged bytes
and reports `ECONNRESET`, as the spec says today.

## D2. In a snapshot

State 4 of a socket: timed out and not told. Like state 3 (refused), only
an Inet stream has it and it is never parked. Once told, the socket is
saved as open.

It is part of version 21, which no release has. A kernel of main between
`keep-datagram-peer` and this change writes files that are still read, and
refuses one with state 4 as corrupt: it never takes it for another state.

## D3. Suspended while it opens

As for any connection (`keep-tcp-across-suspend`), the card keeps it open
while its cell is suspended: it goes on trying, and its 20 s go on too, so
a cell resumed after them is told at once. A fork's copy, and a file
loaded in another boot, get no connection: theirs reports `ECONNRESET`, as
today. Only a connection already given up says `ETIMEDOUT` there.
