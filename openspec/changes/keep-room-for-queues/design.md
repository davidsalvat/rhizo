# Design

## D1. What is set aside

The reserve holds what limits leave unused. It now also holds what limited cells
count for queues: 256 KiB for a socket, 64 KiB for a pipe, the room of a channel. The frames for queues are said before they are
counted and forgotten after they are given back, so another CPU never finds them
free in between.

A filled queue is then both taken and set aside. Cells without a limit, the
kernel's caches and new limits are checked against all of it. A limited cell
taking its own is checked against the reserve less the part for queues,
otherwise it would be refused what it was promised once queues fill.

The two counts are one 64-bit word, changed by one addition: a CPU that looks
sees both changed or neither. 36 bits count frames (128 TiB) and 28 bits those for queues
(1 TiB).

A queue is counted and kept in one change too, so what is set aside never goes
past the limit. For the same reason a copy that gives back pages and files it
inherited, which were never counted for it, loses nothing of what it counts for
its own queues.

What holds at every moment, with `filled` the part of the queues already taken:

    free >= kernel's reserve + what limits leave + (counted for queues - filled)

## D2. What it costs

A filled queue is counted twice against cells without a limit. `N` open sockets
of limited cells keep up to `N` x 256 KiB from them, `N` pipes `N` x 64 KiB and
`N` channels `N` x 521 KiB, even once full. A cell with the default 256 sockets, all
full, keeps 64 MiB more than it holds. The admission of a new limited cell may
be refused for it with memory really free, and so may what the kernel keeps only
if there is room, such as captured output. It refuses; it takes nothing from
anybody.

The exact form gives the part back as the queue grows and sets it aside again as
it shrinks. It costs an update of the reserve on each growth and needs the
queues to give memory back. It is left out until figures of real workloads ask
for it.

## D3. Growth

A queue grows to twice its length, never past its bound, into memory that was
asked for or held, with an allocation that may fail. Only a write that does not
fit in the buffer there is pays for it.

- A cell without a limit asks and holds in one step (`set_aside`, as in
  `ask-before-queues-grow` D1).
- A cell with one does not ask: D1 set it aside. It is refused only where the growth would leave
  less than a quarter of the kernel's reserve, so that what cells hold beyond their
  counts never ends in an allocation that cannot fail. By D1 that does not
  happen; it is counted, and the tests check it stays at zero.
- The buffers of a connection on the card are asked for or held the same way,
  before `connect`.
- A datagram counts its place in the queue besides its bytes. The places
  made ahead count too: with the data they never take more than the bound of a
  queue, and they are made fewer when data needs what unused ones took.
- What is sent to a connection not accepted yet is counted by no cell: it is
  asked for like that of a cell without a limit, whoever sends. What the host
  sends to one is held by the count of the kernel's end, which goes only when
  the cell closed its own or the connection is reset. A reset gives the buffer
  back at once.

The errors are Linux's: `ENOBUFS` for a socket, `ENOMEM` for a pipe. A write
that already queued a part returns its count.

## D4. Who grows a queue for somebody else

- A peer's bytes on the loopback grow the reader's queue in the writer's call,
  for which the writer asks. Both ends are of one cell or its copies.
- Frames from the card go into buffers of a fixed size made at `connect`; TCP's
  window closes when they are full.
- Input that another cell sends is moved into the reader's pipe by the kernel.
  Without memory the message stays in its channel, which is bounded. No change
  of a socket tells that there is memory again, so the boot CPU has it tried
  every 10 ms, and the reader is woken when it arrives.

## D5. Not covered

Copies of a cell do not count the queues they share with their source (change
`count-inherited-memory`). Nothing is set aside for them; only the half of the
reserve of D3 applies. Tables of records (descriptors, interest lists, waiters)
are counted as they are made and are small; they still use allocations that
cannot fail, for which the kernel's reserve is there.

What waits in connections whose client closed before they were accepted is
charged to nobody: at most 256 connections of a network, so 64 MiB, out of
memory that is nobody's. Connections on the card that are still closing after
their cell got its count back give way as soon as the kernel is short, down to
16 of them, 2 MiB of its own reserve.
