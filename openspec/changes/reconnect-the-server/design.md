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

Connected means that the kernel said hello there. The VMM can accept a
connection that the kernel then resets: on QEMU any local process can connect,
which replaces one whose secret has not come yet, and a secret that takes over
2 s is refused. The thread tries again after 20 ms, and neither the log nor any
client sees those attempts. The kernel may send output and records before its
hello, as it admits a connection while it sends: they are handled after
`Event::Connected`.

A request is entered in the server's table and sent under one lock, the
writer's. So it belongs to one connection: it cannot be entered before the
end, answered with an error, and sent after.

**Watches.** A client that watches a cell gets the error too, as part of the
output may be gone. The kernel still has the watch, so the server ends it with
`unwatch` once connected. If the reply that accepted it was lost, `output`
names its cell, and the first output of a `run` or `fork` tells it. Output
that still comes for such a watch goes to the next client that attaches, as
that of any client that went.
So the server keeps nothing for a `run` or `fork` whose reply was lost: its
output, if it ever comes, is enough to end the watch.

## D2: A bound without a deadlock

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

Nor does the bound of `keep-room-for-the-operator` help there: it is one on the
kernel's queue. On a serial line several cells that print still hold up the
operator, though they do not end the connection (issue #693). The `control`
step runs that one case over vsock only, and says so.

## D3: What the log says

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
