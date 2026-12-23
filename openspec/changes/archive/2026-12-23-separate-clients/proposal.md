# Keep the server's clients apart

## Why

The background server of `rhizo up` writes to its clients in the thread that
reads the kernel, and waits for them. A client that watches a cell and stops
reading (a stopped `rhizo attach`, or a socket of `rhizo scope` in other
hands) fills its socket. Then every other client, the audit log and the end
of the VM wait for it.

Two smaller faults are in the same place:

- a reply the server cannot read is only logged, so its client waits for ever;
- when the server has no descriptor left, its accept loop spins.

## What Changes

- The server never waits for a client. What a client has not read waits in a
  queue of its own. Past 16 MiB, new output of cells is lost for that client,
  which reads how many bytes in its place, and its connection stays. Past 32
  MiB, which only replies to its own requests can fill, its connection ends.
- When a client goes, the output still in its queue counts as not written: it
  is held for the next `attach` as `end-watches` holds what a client missed.
- An unreadable reply becomes an error for the request it answers.
- Without descriptors, the server tries again every 100 ms.

## Impact

- Specs: `control-plane` (a new requirement).
- Code: `cli/src/{serve,watch}.rs` and a new `cli/src/peer.rs`; a constructor
  in `xtask` for the test's link.
- A client more than 16 MiB behind a cell loses output. Before, it stopped the
  relay, and with it every other client.
