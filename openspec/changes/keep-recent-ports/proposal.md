# Keep the ports of recent connections from new ones

## Why

Some agent turns of the laptop workload take 1 s or 15 s. The card port of a
connection is drawn at random among the free ones, and a port is free as
soon as its connection is over here. The peer keeps a connection it closed
for longer (60 s on Linux). A new one from the same port whose sequence
number is behind the old one's does not open: Linux answers with a bare
acknowledgment, and QEMU's user network with nothing. The first segment is
then sent again after 1 s, and on QEMU until the peer has forgotten, which
took 15 s. Packet captures show both. With 25 connections in a boot about
one boot in 200 meets it; a cell that opens many short connections meets it
more often.

## What Changes

- The kernel keeps the card ports of the last connections, not only of those
  that gave way, from new ones: the last 1,024 that ended.
- The room is the 2 KiB ring there is, one for the whole kernel: a
  connection that ends writes one entry, a new one looks through it once
  per draw, as before.
- A cell that opens more than that while a peer still remembers can meet an
  old port again, as today. No connection is refused for it: ports in use
  and kept are far fewer than the 28,232 there are.
- No cell learns from it about others: card ports are shown to none.

## Not in this change

A new boot with the address of an old one knows none of its ports. A peer
that outlives the boot, as the host behind a tap device does, can still
cost a connection 1 s.

## Impact

- Specs: `networking`.
- Code: `crates/rhizo-net/src/wire.rs`.
