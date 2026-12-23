# End a watch when its client goes

## Why

A request that watches a cell (`output`, or `run` and `fork` with
`watch`) adds its identifier to the cell's list of watchers in the
control kernel (`kernel/src/control.rs`, `Request::Output`). Only the
cell's end takes an identifier out of that list. The protocol has no way
to say that the client behind a watch has gone.

Two faults follow:

- **Lost output.** Once a `rhizo attach` has ended, the kernel still
  sends the cell's output to it. The relay of `rhizo up`
  (`cli/src/serve.rs`) drops what it cannot write to a closed client,
  and then the route. Output printed between that `attach` and the next
  is lost. `diff_saves` in the `control` step lost `wrote` this way
  about once in three runs on a loaded machine, and once on main
  (0e1bd07). The cell had printed it and gone on to its next wait.
- **Copies that only grow.** Each `attach` that ended leaves its entry
  in the list, and the kernel sends every later chunk of output once
  per entry, until the cell ends. A client, a scoped one included, that
  attaches to a cell N times makes the kernel send all its later output
  N times over the control channel.

## What Changes

- **A request that ends a watch (D1).** `unwatch` names the identifier
  of an `output`, `run` or `fork` request and the cells it watches. The
  kernel takes that identifier out of those cells' lists of watchers,
  with no walk of the whole table of cells. Output of a cell with
  no watcher left is kept within the bound of today (`KEPT_OUTPUT`,
  1 MiB) for the next watcher, as it is before the first one.
- **The relay says goodbye for its clients (D2).** When a client's
  connection closes, the server of `rhizo up` sends `unwatch` for each
  of that client's watching requests. A read of 0 bytes, an error, or a
  failed write counts as gone, a client that shut down only its write
  side included. A client never names another
  client's request: the relay maps identifiers per connection.
- **Output on its way to a client that has gone is kept for the next
  `attach` (D3).** The relay holds what the kernel sends to a watch
  whose client has gone, until the kernel answers its `unwatch`, and
  gives it to the next watch of the same cell, after the kernel accepted
  it and before the kernel's kept output. Rules on the frame order of
  the control channel hold each chunk once, and nothing a live watcher
  saw. Up to 1 MiB per cell and 16 MiB in all.
- **A bound on watchers per cell (D4).** A scoped `output` is refused
  from 8 watchers on, an operator's from 16, with `Error::Invalid` and
  a reason. A host that never says goodbye cannot grow the list, and a
  scoped client cannot lock the operator out.
- **Protocol version (D5).** A new version, to be given by the
  coordinator when the code is ready. A kernel of the version before
  is relayed as today, with D3 still keeping the lost line.

## Not in this change

- What `attach` shows of the past: it shows output from when it starts,
  plus what was kept while nobody watched, as today. Replaying more
  than that (option (c) of the investigation) changes what `attach`
  means and is not done.
- Clients that connect to the vsock without the relay: the bound (D4)
  is all they get.

## Impact

- Specs: `control-plane`, a requirement "Watches end with their client".
- Code:
  - `crates/rhizo-control`: `Request::Unwatch(u32)` and its version;
  - `kernel/src/control.rs`: the request, and the bounds on `output`;
  - `cli/src/serve.rs`: `unwatch` on close, the output kept for the
    next watch of the cell;
  - `xtask/src/control.rs`: the `control` step's new scenarios.
- Hotspots: the control protocol version (from the coordinator), and
  `docs/security.md` (text in the pull request body).
- Not touched: `kernel/src/cell/{live,sched,host}.rs`.
