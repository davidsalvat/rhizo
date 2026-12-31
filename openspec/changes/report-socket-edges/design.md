# Design

## Measured

Waits that returned an event in 4 s, on a connection where nothing happens (x86_64, emulated):

| Entry | Linux | Cell, before |
|---|---|---|
| TCP, `IN`, `OUT`, `RDHUP` | 1 | 1,441,381 |
| Unix stream, `IN`, `OUT` | 1 | 1,427,841 |
| TCP, `IN`, a byte left unread | 1 | 1,091,520 |
| TCP, `IN`, nothing to read | 0 | 0 |

## D1. The stamp

Each socket counts the changes that wake who waits on it (`Net::touch`): bytes, datagrams or connections that arrive, room after its peer's queue was full, the end of its input, a reset, a `shutdown`. The kernel calls `touch` at each of them already, for the waiters. The one it did not call it at is a loopback `connect`, which ends at once: nobody waits for it, but a socket listed before it connects can be written to from then on. The count adds one addition there, and nothing to a receive that wakes no writer or to a send that finds no room.

A reported entry keeps the stamp its socket had before `epoll_wait` looked at it. It is left out as long as the socket has that stamp.

**One stamp for a socket**, not one for reading and one for writing: a change of either reports all that is ready. Linux does the same when data arrives.

**The list is that of `report-edges-once`**, so it is void too when a pipe, an event counter or an `epoll` instance of the cell changes. Adding or changing an entry is such a change. So a socket closed and another opened under the same numbers is never taken for the old one, though its count starts at 0. A socket may be reported once more for it, as a pipe may.

## D2. What a stamp tells

A program never sees a stamp. It sees that a ready entry is reported again, which says that something happened to that socket since.

- Only its own cell, its peer, or whoever took away its channel moves it. Another cell on the same loopback network that is not the peer does not, nor does a cell elsewhere. The kernel's count of all changes would have told of them, which is why it is not used.
- The peer moves it by sending, closing, or reading from a full queue. The first two are what the socket is for. The third shows already, as the socket turns writable.
- Cells that hold the same channel endpoint each have a socket with a count. A change of the endpoint moves them all, and each could see that change before, by asking whether it is ready.

## D3. The network card's sockets

They stay level-triggered. What arrives there goes into `smoltcp`'s buffers and does not pass through `touch`. The number of bytes that ever arrived can be had without a walk, as those taken and those in the queue (`recv_queue`), but that wants a count of its own in the receive path and times on real machines. It is left for a pull request of its own.

A program that waits with `EPOLLOUT` and `EPOLLET` on a connection through the card still loops until then.

## D4. Copies

A fork and a resumed cell start without a list (`report-edges-once`, D2), so what is ready is reported to them once more, whatever their sockets' counts. The count is not in a snapshot.

## D5. A cell of several processes

Its `epoll_wait` asks the sockets with no file held (design D5 of `add-cell-processes`), so it reads a socket's events and its count together, then looks at the files with both. The edge is taken in that second hold, and one process has it.

Two processes can ask one socket at different times and come to the files in the other order. The later one then holds the lower count. A count that is not above the one noted is therefore old, so an edge is never given twice. Counts never fall while an entry is listed (D1).

The count has 32 bits and wraps, so "not above" is the sign of the difference. A socket that changes more than 2^31 times, and at most 2^32, between two looks of one waiter hides an edge from it. Only the socket's own cell or its peer can do that. The edge is told at a later change, once 2^32 are passed.

## D6. Cost

Nothing in a socket's size: the count lies in what was padding, and a line of the crate stops a build whose socket is larger. A noted entry takes 4 bytes more, so each entry of an `epoll` list counts 8 more against the memory of its cell.

Instructions under `-icount` (x86_64, commit 5c2c936 with and without the change, 99 counts): `cell.loopback_rtt` 7,519 to 7,521, `cell.channel_rtt` 8,716 to 8,718, `cell.tcp_resume` 45,405 to 45,411. The largest differences are `cell.revoke` with 102 more (0.25 %) and `cell.copy_rewrites_files` with 4,096 more (0.16 %). `cell.revoke` revokes a handle with 100 copies, and each socket it wakes now counts that; this is read from the code, not traced.

Times on machines with KVM, medians of three pairs on each (run 52930429856, 5c2c936 against e9847dd). The figures of the first EPYC 9V74 are on QEMU `microvm`; the ranges are of all four machines (two EPYC 9V74, a 9V45, a Xeon 8573C) on `microvm` and Firecracker:

| | Without | With | Range |
|---|---|---|---|
| `cell.loopback_rtt_us` | 0.997 | 1.00 | -5.2 to +1.5 % |
| `cell.channel_rtt_us` | 1.13 | 1.14 | -3.7 to +1.2 % |
| `cell.handle_pass_us` | 2.18 | 2.20 | -0.1 to +4.7 % |
| `cell.tcp_resume_us` | 6.68 | 6.82 | -3.1 to +3.1 % |
| `cell.revoke_us` | 4.63 | 4.75 | -9.3 to +3.5 % |
| `net.tcp_rtt_us` | 63.4 | 63.9 | -3.3 to +5.5 % |

**Two losses are not traced.** `cell.view_read_us`, a read of 1 MiB through a live view, takes 3 to 6 % longer on `microvm` and Firecracker of the three EPYC machines (39.9 to 41.5 us on the first), and the same as before on the Xeon. With every function aligned to 64 bytes it is still there on the two 9V74 and gone on the 9V45. Its instructions are the same but for 8 in 277,047, the same read of a cell's own files did not change, and nothing of this change runs in it. So it is likely where code or data came to lie, which was not shown.

`accel.session_open_us` takes 5.1, 5.6, 5.2 and 44.3 % longer on Firecracker (140 to 147 us on the first machine), but -1.5 to +9.8 % on Cloud Hypervisor, -16.3 to +2.1 % on `microvm` and -17.9 to +1.3 % on `q35`. The path is the same length. Under `-icount`, with the whole change (22ed5ef) and without it (6ff6f6b), opening a session takes 26,632 instructions against 26,597, sending the turn 12,912 against 12,897, and closing 20,725 against 20,688, with 503 changes of sockets counted in the whole program. The rest of the time is the wait for the broker, which differs from one answer to the next on both sides.

The instructions and times above, but for those of the session, were taken before D5 was written. D5 changes only the `epoll_wait` of a cell with several processes.

**What it gives:** a program that waits for an idle connection sleeps. Before, it made 1.44 million waits with an event in 4 s, and Linux one.
