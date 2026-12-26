# Design

## Context

A whole save or load moves the snapshot file between the host and the
control kernel. As the code stands on `main`:

- **Host side.** `rhizo` (or xtask's control client) listens on TCP on
  the host's tap address. It is given one connection, admitted by the
  request's one-time token.
- **Guest side.** `Host::stream` (`kernel/src/cell/transfer.rs`) connects
  through the virtio-net card with `smoltcp`. It then loops:
  1. `poll_wire` (forced every turn: `wire_due = 0`);
  2. `send` or `recv` on the socket;
  3. `spin_loop` when nothing moved.

  The loop runs inside the control request (`Control::save` and `load`),
  so the scheduler does not run until the last byte.
- **The card.** `crates/rhizo-virtio`:
  - negotiates `VIRTIO_NET_F_MAC` and `VIRTIO_F_VERSION_1` only;
  - has 64 descriptors per queue of 2,048-byte buffers;
  - a frame is at most 1,514 bytes (`max_transmission_unit`), so a TCP
    segment carries at most 1,460 bytes;
  - `smoltcp` computes every checksum in software;
  - a poll hands at most `POLL_FRAMES` (64) received frames to `smoltcp`;
  - every published transmit buffer notifies the device unless it set
    `USED_F_NO_NOTIFY`.
- **The sockets.** TCP sockets on the card have 64 KiB send and receive
  buffers (`TCP_BUF`), and so a window of at most 64 KiB. At 135 MiB/s, a
  64 KiB window allows a round trip of about 0.46 ms. A tap behind
  Firecracker's event loop can plausibly have that round trip, so the
  window is the first suspect. It is not shown yet.
- **Copies per byte, as read in the code (not measured).**
  - A save: the export into a `Vec`, then into `smoltcp`'s send buffer,
    then into the descriptor's buffer, plus one checksum pass.
  - A load: from the descriptor's buffer into the phy's frame, then into
    `smoltcp`'s receive buffer, then into the `Vec`, plus one checksum
    pass. Decoding then copies the pages into frames.

## D1. What is measured, and how

All of it in release builds (`control` feature, with `profile` where
noted), on the `compare` runner class with KVM, at 16 and 128 MiB, beside
the host-side parts the comparison already prints (`file_save_*_us`,
`file_load_*_us`).

| Figure | Where it comes from |
|---|---|
| VM exits by kind and the card's queue events, received and sent frames and bytes | Firecracker's metrics (`--metrics-path`, flushed after each save and load): `vcpu` exits by kind, `net` counts of frames, bytes and queue events |
| Bytes per exit, per transmit notification, per receive interrupt | the above, divided |
| Turns of the loop, turns that moved nothing, polls of the card, frames per poll | counters in `Host::stream` and `wire::poll`, printed by the control kernel with each transfer when built with `profile` |
| Time in `smoltcp`, in the copies, in the checksums, in the loop's spins | `cost` parts (`Part::Net` and new parts for copy and checksum), with `profile` |
| The negotiated features, MTU, the window the guest advertises, its scale | the card's features printed once; the host's `ss -tin` on the connection while it runs (`rcv_space`, `snd_wnd`, `rtt`, `cwnd`, `mss`) |
| How long other cells wait | a cell that wakes every 1 ms during the transfer, and its largest wait |

These figures and the conclusion go into this design as D2 before any
choice. They cost one `compare`-shaped dispatch, which the coordinator
schedules.

## D2. Findings

To be filled from the run in D1. What the code already shows:

- **No offloads:** every segment is at most 1,460 bytes and checksummed
  by the CPU. 128 MiB is about 92,000 segments each way.
- **A 64 KiB window**, from the socket buffers.
- **No cell runs during a transfer.** This is a fault whatever the rate:
  at 135 MiB/s, a 128 MiB save stops the others for about 1 s, against a
  bound of 5 ms.

## D3. Options, to be chosen with D2's figures

| Option | Expected | What it costs |
|---|---|---|
| **A. TCP with larger buffers and windows** (window scaling, buffers of 1 to 4 MiB counted against the kernel's memory) | If the window limits, the rate grows with it until the next limit (copies, frames per poll). Estimate: 2 to 4 times | Memory per transfer, counted. Nothing changes for the peer |
| **B. A. plus the card's offloads** (`CSUM`, `GUEST_CSUM`, `HOST_TSO4`, `GUEST_TSO4`, `MRG_RXBUF`): 64 KiB segments, no checksums in software | Ten times fewer frames and notifications. Estimate: several times A, if exits limit | `smoltcp` does not segment for TSO itself: a send path that hands it large segments. Offloads trust the host's checksums on receive, the same host as today |
| **C. The bytes over vsock**, on the channel the control requests already use (a second port, or the control stream itself) | No IP, TCP or checksums in the guest; the virtio-vsock credit window instead. Estimate: limited by copies and the credit window | Control protocol change (version reserved first). Removes the host network and the token connection from saves and loads. A VM without a network card could then save and load |
| **D. A load that answers early:** the cell resumes once its records arrive, its pages fetched on first touch or in the background | The first answer in the time of the records and the pages it reads, as Firecracker's restore | A file's CRC32C is checked only at its end, so each page needs its own verification before use: a hash per page in the records, checked before the page is mapped. A cut transfer must kill the cell and leave nothing. It changes the snapshot format and the load protocol |

Every option keeps the conditions of the proposal:
- **Other cells run.** The transfer becomes a step of the run loop
  (like the disk's `poll_disk`), not a loop inside the request. Other
  cells wait at most 5 ms.
- **Memory is counted:** buffers and the file in flight.
- **The peer stays untrusted:** the token, the bounds on received bytes,
  the minimum rate.
- **A cut transfer leaves nothing:** no cell, no frames.

Making the transfer a step of the run loop is needed by every option, so
it comes first.

## D4. Metric

`cell.save_mib_s/rhizo/<vmm>` and `cell.load_mib_s/rhizo/<vmm>`: a whole
save and a whole load of the comparison's agent with 32 MiB of state, from
the request to the reply as the host times it. The median of 7, in
`cargo xtask bench`, run by the control kernel on VMMs with a network
card (or a socket device, under C). A rate is better when higher: the gate
compares it the other way round.
