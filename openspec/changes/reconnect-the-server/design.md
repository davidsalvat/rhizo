# Design

## D1: The server connects again

The thread that reads the connection tells its end, in the same queue as what
it read (`Event::Disconnected`), so everything read before is handled first.
The thread that empties the queue then:

1. closes the way to the kernel: a request made from now on gets an error at
   once, which says that nothing was done;
2. answers each request in flight, once, with an error that says the request
   may have been done or not. Its reply may be lost and the server cannot
   know, so it never sends it again: a `run` done twice is two cells;
3. has another thread connect, with the secret, for as long as it takes. That
   thread puts `Event::Connected` in the queue, and only then do requests go
   out over the new connection.

A request is entered in the server's table and sent under one lock, the
writer's. So it belongs to one connection: it cannot be entered before the
end, answered with an error, and sent after.

**Watches.** A client that watches a cell gets the error too, as part of the
output may be gone. The kernel still has the watch, so the server ends it with
`unwatch` once connected. If the reply that accepted it was lost, `output`
names its cell, and the first output of a `run` or `fork` tells it. Output
that still comes for such a watch goes to the next client that attaches, as
that of any client that went.

## D2: The kernel waits for the host

Until now, with the connection gone, the kernel's frames took the serial line.
That was wrong twice. A frame of output is up to 1 MiB, and every byte of it
stops the CPU on its way through the serial port. And the serial line has
another reader in the server, so a record sent there could be logged before
an older one still being read from the connection.

Once the host has been connected, the kernel sends frames over vsock only.
Between two connections the audit records stay in their 64 KiB ring, which
counts what it drops, and the output of cells stays under its 1 MiB bound.
Replies are dropped: the server has answered those requests. A save is
refused, as its record cannot leave. Before the first connection, and with no
socket device, frames take the serial line as before.

## D3: A bound without a deadlock

The queue between the threads that read and the one that writes the log holds
16 messages of at most 1 MiB. When it is full the reader stops, the sockets
fill, then the kernel's queue, and the kernel's rules apply.

A deadlock needs a circle: the kernel waits for the server to read, and the
server waits for the kernel to read. The thread that empties the queue is the
only one that could close it, so it never waits for the kernel. It wrote one
thing to it, `unwatch`; a thread of its own does that now. It takes the
writer's lock only in D1, when the connection has ended and whoever holds the
lock gets an error. It never waited for clients (`separate-clients`), and
clients' requests are sent by the clients' threads.

It still waits for the disk, on purpose: that wait is what fills the queue.

On the serial line the kernel has no queue, so a full one stops the VM's CPU
until the disk goes on. That is what a serial line does with any reader, and
it is used only where there is no vsock.

## D4: What the log says

At each new connection the server appends
`{"kind": "reconnected", "after": N}`, a record of the host's own: records
after the kernel's number N may be lost. If the next record of the kernel
shows a gap, `{"kind": "records-lost", "after": N, "before": M, "count": C}`
comes right before it. C leaves out the records the kernel says it dropped
itself. `rhizo audit verify` reports the gap as missing records, as before:
they are missing.

At a power off the connection ends too. No line is written then, as nothing
connects again.

## What this does not do

A record the kernel gave to the socket and the server never logged is known
as lost but not saved: issue #666.
