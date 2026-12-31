# Design

## Measured

Idle cells of Bun 1.5.0 on x86_64, `microvm` emulated, one CPU: their CPU time in about 4 s.

| | Before | Prototype |
|---|---|---|
| one long timer | 4.08 s | 0.007 s |
| a loop of 50 ms sleeps | 4.06 s | 0.052 s |
| an idle thread besides | 4.05 s | 0.013 s |

Before, one such cell made about 1.4 million system calls in 2 s. Its other threads waited for the CPU: a snippet on a new thread took up to 7.9 s on one CPU. With the prototype 24 of 24 took 37 to 106 ms.

## D1. When an entry is reported again

The tables of a cell count every change of its pipes, event counters and `epoll` instances (`Tables::changes`): data in or out, an end closed, an entry added or changed. An edge-triggered entry that was reported when the count stood at N is left out of an answer as long as it stands at N.

`epoll_wait` does this in order:

1. It reads the count, N.
2. It looks at each entry, leaving out those reported at N.
3. It writes the events to the cell.
4. It notes the entries it reported, as reported at N.

| Case | |
|---|---|
| Written again while ready | the count moves: reported again, as on Linux |
| A change between 1 and 4 | the note says N and the count is past it: reported again |
| The events cannot be written | nothing is noted: reported again |
| `EPOLL_CTL_ADD`, `EPOLL_CTL_MOD` of a ready one | the count moves: reported |
| `EPOLLONESHOT` too | off after its report, until `EPOLL_CTL_MOD` |
| Written through a `dup` | the same object, the same count |
| Two threads wait on one instance | the first to look takes the edge, the other waits on |
| More are ready than fit | those left out were not noted: the next call gives them |

The second row cannot happen in a call of a cell of one process: the call has the cell's files to itself until it ends. The order keeps it right wherever that is not so, as in D4, and a host test makes the change between the two steps.

**Two equal counts are the same state.** The count is of 64 bits and only grows, so it does not come round. It would start low again only in tables read from a snapshot, and those come in a new `Fs`, without notes. A fork's count goes its own way from its source's, and so does its list, which starts empty.

**One more than Linux.** The count is of all the pipes and counters of the cell, so a change of one is taken as an edge of every ready one. A program must bear that: Linux too may report an edge twice. A count in each object would be exact, and would cost an instruction or two in each pipe call.

It shows with several threads. Two of them wait on a counter and on a pipe that is closed and already reported. The counter is written once: on Linux one thread is told, of the counter. In a cell the other is told too, of the pipe, which it finds closed as before. The counter itself is told of once. `libc_net` runs this case, and a host test names the two entries. Before this change every ready entry was told of at every call.

**Sockets stay level-triggered.** The count of their changes is the kernel's, for all cells. An entry reported again because another cell used the network would tell this one of it. Bun lists no socket this way. A program that lists a socket which stays ready still loops: that needs a count for each socket, and is left out.

An `epoll` instance listed in another stays level-triggered too, as it may hold sockets.

## D2. Where the notes are

Beside the tables, in what each copy of a cell has for itself (`Fs`), and in no entry. A fork shares the tables with its source until one of them changes something. A note in them would copy them at the fork's first wait, or be read by the other cell.

- **One list**, of the entries reported at one count. When the count moves the list is void as a whole, so none is ever stale, whatever is closed, changed or numbered again.
- **Bounded**: in order, and at most as long as a cell may have descriptors (1,024), so that no call takes long. What does not fit is reported again. An entry of an `epoll` list counts its room there against the cell's memory.
- **No byte more in a cell's record.** A field of its own made `Fs` 8 bytes longer. That moved what every cell has in its first five cache lines, which a build check refuses. So the list is in the box `Fs` already has for what is counted for others, there only once needed.
- **Not in a snapshot.** A resumed cell and a new copy start without a list, so what is ready is reported once more.

## D3. Cost

Counted on x86_64, `microvm` emulated with `-icount`, against the commit this starts from:

| Instructions | Before | After |
|---|---|---|
| `cell.fork_touch` | 7,804,265 | 7,804,265 |
| `cell.fork` | 3,029 | 3,029 |
| `volume.poll` | 2,518 | 2,518 |

A cell's record has no byte more. A wait on edges copies no tables, in a fork either (`a_fork_has_edges_of_its_own`).

Idle cells of Bun 1.5.0 as in "Measured", with the final code, their CPU time in about 4 s: 0.005 s with one long timer, 0.10 s in a loop of 50 ms sleeps and 0.012 s with an idle thread besides.

## D4. The processes of a crew

They share one `Fs` behind a lock. Until task 5.2c4 of `add-cell-processes` their entries are level-triggered as before. There an edge goes to one process: whether it is old, and the note, are asked in one hold of the lock.
