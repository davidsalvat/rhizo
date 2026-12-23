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
- **Every ancestor too.** `P`'s room alone does not bound a subtree, since
  a child may start while cells wait: load 10 MiB under `P`, give a new
  child `Q` those 10 MiB as its limit, load 10 MiB under `Q`, and so on,
  16 levels deep. So for `P` and for each of its ancestors with limits, the
  cells waiting anywhere in that ancestor's subtree, with the new one, are
  also at most its own descendant limit, and their snapshots at most its
  own memory limit.

The placement's own limits are not summed. Several snapshots may be loaded
to resume one of them, and the resume checks them against the budget as it
is then.

**No new state.** All the sums come from one pass over the control table at
each load. For each waiting row only, the kernel walks up from its parent to
the first cell of `P`'s own chain, and adds it there and above. A resume, a kill or the end of the entry gives the room back
because the entry no longer waits.

**A cell loaded to be a root**, with or without an egress or limits of its
own, waits for no cell. Only the operator may load one, and as with any root
of theirs nothing bounds how many: it is not counted, and no cell's end ends
it.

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
domains. By D1 a subtree can therefore hold at most its memory limit in
cells, and as much again in snapshots that wait, the second only out of
memory that nobody was promised.

## D4. The refusal

`Invalid`, as for a child that does not fit, with the figures:

- `cell 3 has room for 4 more cells, and 4 wait for it already`
- `cell 3 has 6.0 MiB free: 4.0 MiB wait for it, and this file is 3.0 MiB`
- `cell 1 may hold 10.0 MiB: 10.0 MiB wait below it, and this file is
  3.0 MiB` (an ancestor's limit; the number of cells likewise)

Nothing is fetched, and nothing is kept. A scoped client reads figures of its
own subtree only: an ancestor above its root is named as `a cell above`,
without figures.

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
- **The parent ends.** **Decided by the coordinator: the cells that wait for
  it end too**, whether it was ended itself or by its own parent's end, each
  with its `ended` audit record. This replaces the last point of D4 of
  `scoped-transfers`, by which they stayed for the operator alone. They would
  count for nobody, so a client could end a parent and start again with a new
  one. Their resume could only fail, and the client has the file it loaded.
  A placement that asks for promotion changes nothing here: only a cell in
  the tree is promoted.
- **The parent moves** (`reparent`). What waits goes with it. Like a lowered
  limit, that ends nothing and is checked at the next load.

## D6. The rows of ended cells

Today **nothing drops them**. The row of a cell that ended stays in the
control table, with up to 1 MiB of its last output, until `kill` names it
again. A scoped client cannot even do that, since an ended cell is in no
subtree. So a client that runs or loads a cell and kills it, again and again,
grows the table for ever, within every limit of its subtree.

- **The bound: 1,024 rows of ended cells and 4 MiB of their output**, for the
  whole kernel.
- **Who loses a row. Decided by the coordinator:** past 1,024 rows, the
  domain with the most ended rows forgets the one that ended first. Past
  4 MiB, the domain whose ended rows hold the most output does. A tie goes to
  the row that ended first, and past 4 MiB a row without output stays, as
  forgetting it makes no room. So no domain makes another's exit status and
  unread output disappear while it has more itself. Closing connections
  follow the same rule (`crates/rhizo-net/src/wire.rs`).
- **The domain of a row** is the host's number of a root, kept in the row
  from the start (one `u32`): its own for a root the operator starts, loads
  or forks, and its parent row's for any other cell. A move by the operator
  sets it for the cells that move.
- **A client inside a domain can bring about new roots:** it can start a
  child that is promoted when its parent ends, and end the parent, and a cell
  can promote a descendant. A promoted cell therefore keeps the number in its
  row, and what it starts later inherits it: it counts for the domain it came
  from. The numbers are never used again, so one whose root is forgotten
  stands for that domain only.
- **When:** once in each turn of the control loop, after watchers got the
  last output and the end, and the audit records left. A client attached to
  a cell never loses its end.
- **What the operator sees:** `ps` no longer lists every cell that ever
  ended, and `attach` to a forgotten one says there is no such cell. The
  audit log on the host has every end.
- **What remains:** many domains with a row each still push out each other's.
  Only the operator makes domains that count as such.
- **Work:** at most 1,025 ended rows are looked at for each one forgotten,
  and so at most 1,025 domains. No other table is kept.

With it the table holds at most the cells of the tree, the waiting ones and
1,024 rows. Waiting cells loaded as roots are the operator's alone.

## Costs

Only a `load` under a parent pays the first two. Measured on the host with
the code of `rhizo-cap`, in a release build and as the best of 20 runs, with
the waiting cells spread over many parents:

| Where the waiting cells are | 1,000 | 65,000 |
|---|---|---|
| Below the parent of the load | 0.08 ms | 12 ms |
| At the deepest level of another branch of its domain | 0.48 ms | 57 ms |
| In another domain | 0.02 ms | 4 ms |

- **The pass** also finds each waiting row's parent in the table by binary
  search, which the figures leave out.
- **The most there can be** is about 65,536 waiting rows. An idle cell's file
  is 13 KiB, so that many hold over 850 MiB of snapshots, and each was itself
  moved over TCP. A row with the parent of the row before reuses its walk:
  65,000 cells that wait for one parent take 0.16 ms.
- **D6:** forgetting one row of 1,025 takes 9 to 16 us, whether they are of
  one domain or of 1,025. When a subtree of 65,536 ends whole, finding the
  64,512 to forget takes 1.1 ms. Nothing is looked at while no cell ended.
