# Limits set while a cell is suspended hold when it is resumed

## Why

A cell's snapshot holds the limits it had when it was suspended, and a
resume in place gave it those. What the operator, or the end or the
placement of a child, changed in the ownership tree meanwhile was shown by
`ps --tree` and not enforced: a cell suspended with 32 MiB, lowered to
16 MiB and resumed took 32 MiB. The same held for sockets and CPU time.
The kernel also took a suspended cell to use nothing, so its limits on
memory and sockets could go below what it holds, or a child be placed in
that memory or get those sockets, and what is set aside for it did not
follow its limit.

## What changes

- The ownership tree is the truth for a cell the host holds suspended: its
  resume takes its limits from its node, lowered or raised.
- A suspended cell counts for the memory and sockets it holds and the CPU
  time it has used. A limit below that is refused, as for a running cell,
  and so is a child that would take of it.
- What is set aside for a suspended cell follows its limit at once.
- One record keeps what the kernel knows of a suspended cell, in place of
  two lists.

Not changed: a snapshot loaded from bytes, and a copy, keep their own
limits, checked by admission. Network budgets, deadlines, egress policies
and CPU sets are read from the tree and held already; they get tests.
Weights and CPU caps are given only when a cell is placed, and the
descriptor limit only to a live one, so none can change in a suspend.

## Impact

- Specs: `cell-hierarchy`.
- Code: `kernel/src/cell/{host,tree,snapshot,budgets,signals}.rs`,
  `crates/rhizo-fs` (how many sockets files hold, without a walk).
- No change to the snapshot format or the control protocol.
