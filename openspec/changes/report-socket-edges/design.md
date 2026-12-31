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

## D5. Cost

8 bytes in each socket. A noted entry takes 12 more, so each entry of an `epoll` list counts 24 more against the memory of its cell.

Instructions under `-icount` (x86_64, commit 5c2c936 with and without the change, 99 counts): `cell.loopback_rtt` 7,519 to 7,521, `cell.channel_rtt` 8,716 to 8,718, `cell.tcp_resume` 45,405 to 45,411. The largest differences are `cell.revoke` with 102 more (0.25 %) and `cell.copy_rewrites_files` with 4,096 more (0.16 %). Times on machines with KVM are still to come.
