# Proposal

## Why

Killing or suspending a subtree is done today in one hold of the host:
`Tree::subtree` lists every cell breadth first, then each one is ended
or suspended. At 65,000 cells the listing alone takes 11 ms (58 ms at
the bound of the table), and the ends and suspends add about 2.5 µs and
6 µs a cell on the CI hosts. For that whole time no request is answered,
no deadline expires and no output goes out. That is item 3 of the
`park-idle-cells` design (D9). A cell that exits above 65,000 cascading
descendants does the same with no request at all: about 160 ms of ends
in one hold, and its `promote` children are promoted, each with its
whole subtree, in that same hold.

Splitting the work alone is not enough. Between two parts the subtree
can change: a cell not yet reached can make a child, move, or keep
writing and sending for as long as the walk lasts. And what `suspend
--tree` returns would no longer be the subtree at any one moment.

## What Changes

- **Closing subtrees.** A kill or suspend of a subtree, and the end of a
  cell with descendants, first mark the subtree's top *closing*. From then on no cell of the subtree runs: each one is
  taken out of the scheduler the first time it would be picked, or at
  the end of the slice it is running. Nothing is made in the subtree,
  nothing moves into it or out of it, and cells that end in it keep
  their nodes until the walk reaches them, where their policy for their
  children applies. A cell asking for a child
  there gets `EAGAIN`.
- **Walks in parts.** A post-order cursor goes down the subtree, children
  before parents. One part handles at most 512 cells for a kill or 64
  for a suspend, and stops early after 5 ms. Open walks take turns, one
  part per turn of the host's loop in all, and the loop runs cells
  between parts. The deadline expiry goes by parts too.
- **One moment.** `suspend --tree` returns the subtree as it was when it
  was marked. A cell whose suspend is refused runs again when the walk
  ends.
- **Ends by parts.** A cell's end cascades to its descendants, and
  promotes its `promote` children, as such a walk too.
- **Nesting.** A walk seals its top at once, refusing growth below, and
  waits, sealed, for the walks already open inside it; then it counts
  its cells, reserves room to stop them, and marks. Inside a closing subtree only a kill or an end
  inside a suspend may open, and the suspend waits for it. Everything
  else is refused as busy.
- **Metrics.** `cell.tree_kill_part_insns` and `cell.tree_suspend_part_insns`
  in `cargo xtask bench`. Their baseline entries come in the next
  baseline pull request.

## Impact

- Specs: `cell-hierarchy` (two requirements added: closing subtrees, and
  their shape kept) and `control-plane` (two added: kill and suspend of a
  subtree in parts, and walks that meet).
- Code: `crates/rhizo-cap` (`tree.rs`: the mark, the dead nodes, the
  cursor, `Error::Closing`); `kernel/src/cell/tree.rs` (the walks,
  `settle`); `sched.rs` and `gang.rs` (picking stops a closing cell,
  among the sleepers); `rhizo-sched` (sleepers that never wake);
  `control/tree.rs`
  and `control/budgets.rs` (requests and expiry by parts);
  `cell/bench/`.
- Hotspots: `sched.rs` (one pull request at a time). The
  tree files come after #504 and after task 1.6 of
  `count-inherited-memory`.
- No snapshot format change. No control protocol change: a reply waits
  for its walk's end, as `run`'s output does.
