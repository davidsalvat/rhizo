# Close connections without a trace

## Why

A connection a cell closed stays on the network card until its peer closes
too, for 60 s at most. Two things were wrong with those whose peer does not:

- All that time the kernel polled the card as for a connection in use, every
  20 us, with nobody waiting for anything: 14,510 polls in 500 ms with one
  such connection (x86_64, QEMU). It also failed the in-kernel test
  `a_request_of_nobody_waits_quietly` when an earlier test's connection was
  still closing.
- One that gave way to a cell's quota or to a kernel short of memory left the
  card at once, and its peer was not told. Its port was free to be drawn
  again. The peer, which still had the old connection, could leave the new one
  without an answer until it was given up after 20 s. With the port forced, 4
  of 12 connections to a server behind QEMU's network ended that way and 6
  took a second longer; with a port of its own, none of 12. A run of the
  in-kernel tests had a connection refused where this can happen
  (`closing_connections_stay_within_a_domains_sockets`). Those given up after
  60 s were not told either.

## What Changes

- While every connection on the card is closed by its cell and all it sent is
  acknowledged, an idle kernel looks at the card every 100 ms, or sooner if a
  timer of the connection says so. Any other socket on the card, or bytes not
  acknowledged yet, keeps the 20 us of design D4 of `add-virtio-net`.
- The ports of the last 1,024 connections that gave way are not drawn. That
  takes 2 KiB, once. They still leave at once and untold: `smoltcp` sends a
  reset only from a poll of the card, and the memory is needed now.
- A connection given up after 60 s, or reset by the kernel, leaves once its
  reset went out. That may take another question for its peer's hardware
  address, and 2 s at most.

With nothing else on the card, a peer's close is seen up to 100 ms later.
While cells run, the card is polled as before, at every millisecond at least.

## Impact

- Spec `networking`; `crates/rhizo-net/src/wire.rs`, `kernel/src/wire.rs`.
- No design of its own.
