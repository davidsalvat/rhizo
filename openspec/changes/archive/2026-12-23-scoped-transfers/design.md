# Design: scoped transfers

## Context

- `rhizo save` and `rhizo load` open a TCP listener on the host, name it in
  the request with a one-time token, and the kernel connects to it through
  the network card (design D2 of `snapshots-on-disk`). The operator's own
  client is trusted to name it.
- A scoped client speaks the same protocol over the socket of `rhizo
  scope`, which wraps each request as `scoped {N, request}`. The kernel
  decides what is inside (design D14 of `add-cell-hierarchy`).

## D1. Who names the address

**Decided by the coordinator: the relay does, never the client.**

- `rhizo scope` decodes each request already. For `save`, `save_tree`,
  `save_views` and `load` it opens the listener `rhizo save` opens
  (`xtask::control::Transfer`) and replaces the request's address and
  token with that listener's. The rest of the request goes on unchanged.
- **How the bytes reach the client.** Three ways were weighed:
  - (a) The client passes a descriptor (`SCM_RIGHTS`) with the bytes of
    its request: a file or a pipe it opened itself. The relay copies
    between it and the kernel's connection. The client uses only what it
    could open already, and nothing on the host connects anywhere for it.
    **Decided by the coordinator: (a).**
  - (b) The relay connects to the address the client named. It moves the
    hole from the kernel to the host: the client would choose where the
    relay connects.
  - (c) Frames of bytes over the socket. It needs new messages, so a
    protocol version, for what a descriptor gives.
- Descriptors are taken in the order they come, one per transfer request.
  A transfer request without one, and a client that sends one with
  any other request, are refused `Invalid` with a text that says so. No
  more than one waits at a time, so that a client cannot fill the relay's
  table.
  **As built:** a descriptor waits for the client's next transfer request,
  whatever comes between them, and a second one while one waits ends the
  connection. A stream socket gives no message boundaries, so the relay
  cannot tell which request a descriptor came with; the bound of one is
  what matters, and it holds.
- Each transfer copies in a thread of its own, so other requests of the
  client go on.
- **A `load` whose descriptor ends early.** If the descriptor gives its end
  of file before the size the request announced, the relay closes the
  kernel's connection and answers the client `Failed` with a text of its
  own ("the descriptor ended after N of M bytes"), in place of the kernel's
  reply that the transfer was short. Bytes past the size are not read.

**How a transfer ends.** A client's descriptor can block for ever: a pipe
nobody fills or reads. The copy therefore never waits on it alone.

- The thread waits in one `poll` on four descriptors: the listener (then
  the kernel's connection), the client's descriptor, the client's
  connection to the scope socket, and one end of a socket pair whose other
  end the relay holds with the request.
- It ends at the first of these:
  - every byte was copied. For a `save` the relay closes the kernel's
    connection only once the client's descriptor took them all, so the
    kernel's reply says that the file is whole;
  - the kernel's connection closed or failed (a stalled transfer, D2,
    ends so);
  - the client disconnected;
  - the kernel's reply to the request came, which the relay tells by
    closing its end of the pair. A request the kernel refuses before it
    connects ends so;
  - the kernel did not connect within the time `rhizo save` allows
    (`TRANSFER_WAIT`).
- The thread owns the listener, the connection and the client's
  descriptor, so all go when it returns, on every path.
- **No read or write blocks after the `poll`.** Another holder of the same
  pipe can empty or fill it in between, and `O_NONBLOCK` set on the
  client's descriptor would change the client's own. The relay so opens a
  pipe again through `/proc/self/fd`, non-blocking, only in the direction
  the request needs, and only if the client's descriptor already has it
  (`F_GETFL`): opening again must give no right the client did not pass. A
  regular file is used as it came, at its offset. Any other kind of
  descriptor is refused.
- **Bound.** One `rhizo scope` runs at most 4 transfers at once, over all
  its clients. One more is refused `Failed`,
  with the reason, and its descriptor is closed.

**Can the kernel tell?** No. A scoped request arrives in the relay's frame
whoever chose the address, and the relay and the operator's client use the
same socket of `rhizo up`. The kernel therefore keeps checking cells only,
and the guarantee rests on the relay, which is the only process that
holds the unscoped socket. A client that can open that socket is the
operator.

## D2. A bound on the whole transfer

**Decided by the coordinator: 1 MiB in every 10 s.**

- `Host::stream` restarts its 10 s only once 1 MiB more has moved since it
  last did, instead of on any byte. A transfer of `S` bytes so ends within
  10 s for each MiB of `S`, plus 20 s.
- 1 MiB in 10 s is far below what the slowest VM in use does (QEMU without
  KVM). The implementation records that rate in the pull request before
  it fixes the bound.
- The error stays `Transfer::Stalled`, whose text says the rate.

**What it does not solve.** `stream` runs inside the control loop, so a
transfer still holds every other request, and on one CPU every cell, for
as long as it lasts. Serving others meanwhile needs:
- the transfer kept as state (its socket, how much went, the snapshot it
  reads or fills) that the control loop advances once per turn, as it
  already polls the card;
- the cell saved held for the transfer: a `resume` or `kill` of it is
  refused until it ends, since the bytes come from its frames;
- the memory of a `load` reserved at its start, and given back if it
  fails;
- the reply sent when it ends rather than when `execute` returns.

That is a step of its own, not part of this change.

## D3. Audit

The record of a scoped request let through gains the endpoint for a
transfer: `save cell 5, scoped to cell 3, to 10.0.2.2:40123`. The token is
a secret of the transfer and is never written.

## D4. A loaded cell that waits for its place

**Decided by the coordinator, as written here.**

- `load` of a suspended cell keeps the parent asked for with the entry
  (`Pending`), and the cell joins the tree when it resumes.
- `inside` answers for such an entry from that parent: inside when the
  parent is. `list`, `resume`, `save`, `kill` and `output` follow.
- A cell loaded as a root by the operator stays outside every subtree.
- A resume whose placement is refused leaves the cell suspended, waiting
  for the same parent, and so inside where it was; its bindings are
  dropped, as a refused binding drops them. If the cell cannot be
  suspended again (no memory for it), it is ended: it would run as a root,
  outside its parent's limits and policies.
- If the parent ended meanwhile, the entry is outside, and `resume` fails
  as it does today for the operator.

## Risks

- A client written for the old behaviour stops working for `save` and
  `load`. No client in this repository does it.
- A regular file on a file system served by a process (FUSE) can block a
  read or a write that `poll` said would not. The thread then stays until
  that file system answers. The bound of D1 caps how many can.
- A client that reads its pipe slowly makes the relay's copy slow, and so
  the kernel's transfer: D2 ends it. The relay does not buffer the file.
