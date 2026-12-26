# Design

## D1: What goes into the queue

The queue to the host ends the connection at 4 MiB, so that a host that reads
nothing cannot fill the kernel's memory. What goes in, and until when:

| Frame | Who causes it | Goes in while | Past that |
|---|---|---|---|
| output of a cell | the cell | less than 2 MiB wait | stays with the cell, at most 1 MiB in its capture and 1 MiB in its row |
| the end of a cell, for a watcher | the cell | as its output, after the last of it | stays with its row |
| an audit record: refusals, approvals asked for, ends of children, lockfiles, deadlines | the cell | less than 2.5 MiB wait | stays in the 64 KiB ring, of which cells fill half at most; what does not fit is counted in the next record |
| an audit record of what the host did | the host | the same | the ring's other half |
| a reply | the host's request | always | |
| a hello | a new connection | always | |

So cells fill 2.5 MiB at most, and one record more, and nearly 1.5 MiB are
left for replies. A frame holds 1 MiB at most. The headers count: 64 bytes for
each watcher, more than its frame of output and its end take. With tens of
thousands of watches they alone would pass the bound.

**What is left.** The host can still end the connection by itself, with
requests whose replies it does not read. A cell decides part of the size of
some replies (the rows of its children, the lockfiles it asks with), but not
that they are sent.

**Turns.** Each time the kernel sends output, every 10 ms at most, it divides
the room there is by the watchers of all cells, and each gets that much of its
cell's output. A cell that prints without pause then takes its part and no
more, whatever its place in the table. A part is 4 KiB at least. With so many
watchers that not all get one, the kernel serves cells in order until the room
ends, and begins with the next cell the next time. Below 64 KiB of room, a
part for the 16 watchers a cell may have, it sends no output, so the cell
whose turn it is always fits.

**Killing a cell that ended** forgets its row at once. Its watchers get what
there is room for, then its end; the rest of its output goes with the row.
Those ends, 16 at most, are part of what the request costs. A row that goes
because too many cells ended (`bound-waiting-loads`) loses its output, and
stays until its watchers know its end.

**A save** (`record-saves-in-the-kernel`, D7) is refused if its record cannot
leave, which now includes a record that has to stay in the ring. The kernel
waits as long as before.

**Rows.** The kernel forgets the rows of cells that ended only once their
records went into the queue, as a record names its cell by the row. Rows
come from requests of the host, so none are added while it is away. While it
is there and reads, records wait only behind replies: output stops at 2 MiB,
below them, so the queue comes under 2.5 MiB again and the ring empties.

## D2: Between two connections

Before the host's first connection, and in a VM with no socket device, frames
take the serial line as before. So do panics and the boot's text, always.

From the first connection on frames take vsock only. While there is none:

- output waits with its cell, bounded as above;
- audit records wait in the ring, bounded and counted;
- a save is refused;
- a reply is dropped: the connection that asked is gone.

**Rejected: the serial line as the way out**, as it was. The server's requests
do not arrive there while a connection is expected, so it helps nobody, and
each byte stops the CPU.

## Cost

The paths of cells do not change. The control loop walks its table twice a
turn, as before, and a third time only while some cell is watched.

**A frame goes one way.** The host may make its first connection while the
kernel sends a frame. Whether that frame was taken is decided before the
device is looked at, so it takes the serial line and is not lost.
