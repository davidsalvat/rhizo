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
    between it and the kernel's connection. **Chosen.** The client uses
    only what it could open already, and nothing on the host connects
    anywhere for it.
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
- The relay writes at most the size the request names (`load`) and copies
  in its own thread, so other requests of the client go on.

**Can the kernel tell?** No. A scoped request arrives in the relay's frame
whoever chose the address, and the relay and the operator's client use the
same socket of `rhizo up`. The kernel therefore keeps checking cells only,
and the guarantee rests on the relay, which is the only process that
holds the unscoped socket. A client that can open that socket is the
operator.

## D2. A bound on the whole transfer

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
- the cell saved held for the transfer: a `resume` or `kill` of it answers
  `Busy` until it ends, since the bytes come from its frames;
- the memory of a `load` reserved at its start, and given back if it
  fails;
- the reply sent when it ends rather than when `execute` returns.

That is a step of its own, not part of this change.

## D3. Audit

The record of a scoped request let through gains the endpoint for a
transfer: `save cell 5, scoped to cell 3, to 10.0.2.2:40123`. The token is
a secret of the transfer and is never written.

## D4. A loaded cell that waits for its place

- `load` of a suspended cell keeps the parent asked for with the entry
  (`Pending`), and the cell joins the tree when it resumes.
- `inside` answers for such an entry from that parent: inside when the
  parent is. `list`, `resume`, `save`, `kill` and `output` follow.
- A cell loaded as a root by the operator stays outside every subtree.
- If the parent ended meanwhile, the entry is outside, and `resume` fails
  as it does today for the operator.

## Risks

- A client written for the old behaviour stops working for `save` and
  `load`. No client in this repository does it.
- A client that reads its pipe slowly makes the relay's copy slow, and so
  the kernel's transfer: D2 ends it. The relay does not buffer the file.
