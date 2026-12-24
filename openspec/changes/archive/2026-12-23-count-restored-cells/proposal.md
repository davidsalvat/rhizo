# Count what a restored cell brings

## Why

A cell with a memory limit filled it with a file, was suspended and
resumed, and could fill it again: 8 MiB more under a limit of 8 MiB, on
both architectures. A resumed cell got a new meter that counted its pages
as they came back and nothing of its files, names, sockets or pipes. Each
suspend and resume gave it the room once more.

Resumed lazily, it could not even keep running. Its pages still in the
snapshot were not counted, so it was told it had room, filled its limit,
and was killed at its next touch of a page of its own, refused as past the
limit.

A cell that left its domain lost the count of its files too: the count was
set to that of its private copies.

## What changes

- **In place**, the new meter takes over the count the cell had. Blocks
  and names a fork inherited stay uncounted, as before the suspend; task
  3.1 of `count-inherited-memory` counts them. What is given back for a
  suspended cell (a channel, a view's room, a model session) lowers the
  count it comes back to.
- **From bytes**, all it brings counts: its files are its own there. Past
  its limit it is in the state of a cell whose limit was lowered below its
  use: it keeps what it has and gets nothing more. `rhizo load --memory`
  says so when it is the case.
- **Pages still in the snapshot** count from the resume on. Bringing one
  back changes neither the count nor can the limit refuse it.
- Private copies count beside the cell's files.

Not changed: copies of a template (task 3.1), what is set aside for a
cell while its pages come back (task 2.3 of `count-inherited-memory`), the
snapshot format and the control protocol.

A cell with no limit pays nothing for it but one comparison per page
brought back.

## Impact

- Specs: `cell-hierarchy`.
- Code: `crates/rhizo-cell/src/quota.rs`, `crates/rhizo-abi/src/lib.rs`,
  `kernel/src/cell/{live,snapshot,host,ops,tree,publish,fault,slice,gang,held,accel,modules,views}.rs`,
  `cli/src/main.rs`.
