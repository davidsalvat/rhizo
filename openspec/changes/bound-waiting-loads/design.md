# Design: bound the cells that wait for a parent

## D1. What counts

**Decided by the coordinator: against the parent's limits.**

For a `load` of a suspended cell under parent `P`, before any byte moves:

- **Waiting cells** are the entries of the control table that are suspended,
  not yet in the tree, and whose placement names `P`. A cell suspended after
  it ran is in the tree and already charged there.
- **Number.** The waiting cells and the new one are at most the descendants
  `P` may still have, and with its live children at most 1,024
  (`CHILDREN_MAX`). Each counts one, whatever descendants its own placement
  asks for.
- **Memory.** The sizes of the waiting snapshots and the size the request
  announces are together at most the memory `P` has free. A loaded snapshot
  is kept as the bytes of its file, so its size is what it holds.
- **What `P` has free** is what `Tree::free_budget` says and what a new
  child is checked against: its limit, less what it uses itself, less the
  limits of its live children, each counted whole whatever the child uses.
  A nested parent's room was carved out of its own parent's, so what waits
  anywhere in a subtree is bounded by the limits of the subtree's root.

The placement's own limits are not summed. Several snapshots may be loaded
to resume one of them, and the resume checks them against the budget as it
is then.

**No new state.** Both sums come from one pass over the control table at
each load. A resume, a kill or the end of the entry gives the room back
because the entry no longer waits.

**A template** loaded under a parent joins the tree at once and is charged
as a child: nothing changes for it.

## D2. A parent without limits

A cell may have children only if its memory, sockets and descendants are all
limited. A `load` under any other parent is refused at once with the reason
the resume gives today (`TreeError::Unlimited`). So there is always a limit
to count against.

## D3. Memory set aside for others

The snapshot takes memory of the kernel's, not of what `P` has set aside.
The check of today stays beside the new one: `cells_may_take` refuses a load
that would touch the kernel's reserve or what is set aside for reserved
domains. A subtree can therefore hold at most its memory limit in cells, and
as much again in snapshots that wait, the second only out of memory that
nobody was promised.

## D4. The refusal

`Invalid`, as for a child that does not fit, with the figures:

- `cell 3 has room for 4 more cells, and 4 wait for it already`
- `cell 3 has 6.0 MiB free: 4.0 MiB wait for it, and this file is 3.0 MiB`

Nothing is fetched, and nothing is kept. A scoped client reads figures of its
own subtree only.

## D5. Order of events

- **Two loads at once.** The control loop serves one request at a time and a
  load holds it until its last byte, so a second load is checked when the
  first is an entry that waits, or gone. If transfers ever run beside other
  requests (design D2 of `scoped-transfers`), a load being received must
  count from the moment it is accepted. The spec says so, whoever changes
  that.
- **Later changes of the parent.** If its limits are lowered, or a child
  starts, while cells wait, those cells stay. Nothing is ended for a limit
  that changed. New loads are refused until there is room, and the resume of
  a cell that no longer fits is refused as today, the cell still waiting.
- **The parent ends.** The waiting cells stay, and only the operator reaches
  them (D4 of `scoped-transfers`): their parent is in no subtree. They no
  longer count for anyone. A scoped client can end a parent in its subtree,
  so this would let it start again with a new one. **The kernel therefore
  forgets the cells that wait for a parent when that parent ends**, with an
  `ended` audit record each. Their resume could only fail.

## Costs

One pass over the control table for each `load` under a parent: no cost for
other requests. A load moves at least a snapshot's bytes over TCP.
