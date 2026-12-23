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

A connection that opened keeps `smoltcp`'s timeout for unacknowledged bytes
and reports `ECONNRESET`, as the spec says today.

## D2. In a snapshot

State 4 of a socket: timed out and not told. Like state 3 (refused), only
an Inet stream has it and it is never parked. Once told, the socket is
saved as open.
