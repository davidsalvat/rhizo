# Design

## Context

`Host::kill_tree` and `Host::suspend_tree` (`kernel/src/cell/tree.rs`)
list the subtree with `Tree::subtree` (breadth first, one look per
child), then end or suspend each cell, all in one hold of the host.

A cell that ends with descendants does the same without any host
request. `Host::settle` ends every descendant whose policy is `cascade`,
and promotes every child whose policy is `promote`. For each promoted
child it syncs and unshares every cell of that child's subtree. All of
this happens in one hold.

| What | Cost on main |
|---|---|
| `subtree` of 65,000 cells | 11 ms (58 ms at the bound) |
| one end | about 12.5 k instructions, 2.5 µs (`crowded_kill`, CI) |
| one suspend | about 80 k instructions, 6 µs (`crowded_suspend`, CI) |
| one move of a single cell | about 27 k instructions (`crowded_move`, CI) |
| a cell with 65,000 cascading descendants exits | about 160 ms of ends, in one hold |

The figures for the cascade and for promotion are estimated from those
per-cell costs. Task 1.0 measures them on main before any code is
written.

There are three kinds of walk:

- **kill**: `kill --tree`. Every cell ends, whatever its policy.
- **suspend**: `suspend --tree`.
- **end**: a cell that ended with descendants. Each descendant's policy
  for its parent's end applies.

The same machinery runs all three.

## D1. Closing: the mark and what it refuses (`rhizo-cap`)

**The mark.** A walk's first act sets `closing` on its top node: one bit
of plain data in `Tree`. It is never in a snapshot, because only the
walk snapshots a closing cell, and the walk clears the bit at its end.

**Finding the top.** `Tree::closing_top(id)` walks up the parents, at
most 16 (`DEPTH_MAX`), and returns the closing top above `id`, if any.

**What is refused** under a closing top, the top included, with
`Error::Closing`:

- making a child, module or copy (`insert_child`, `add_module`,
  `add_copies`). A cell's own request gets `EAGAIN`; the host's
  `run --parent` and `fork` get "closing".
- `reparent` with either end inside.
- `set_limits`, `set_egress` and a CPU set on a node inside.

**Ends inside: dead nodes.** A cell of a closing subtree may end for
another reason: it exits, it faults, or the host kills that one cell.
Then it keeps its node as a *dead* node (`Node::dead`, no cell behind
it, its children still under it), and:

- its finished record goes out at once, as today;
- its charges stay on its parent until the node is removed;
- its policy for its children applies when the walk reaches the node
  (D2), not before.

So only walks remove nodes of a closing subtree, and only walks move
nodes out of it (D2).

## D2. The cursor (no queue)

**The common case opens no walk.** When no walk is open, a cell that
exits above a few descendants has them ended or promoted in `settle`
itself, as the walk's first part, within the same bounds (512 cells,
5 ms). A walk opens only for what is left after that. So what `run`,
`ps` and a waiting parent see at once does not change, and
`crowded_end` and `crowded_kill` stay level.

The tree has `parent`, `first_child` and `next_sibling`. A post-order
walk keeps only `cursor`, the next node to act on, and `top`.

- **Start.** From `top`, follow `first_child` down to a node with no
  child.
- **Step.** Before acting on the cursor `c`, take its successor:
  - none if `c == top`;
  - else, if `c` has a next sibling `s`, the first leaf under `s`;
  - else, `c`'s parent.
- **Act** on `c`, by the kind of walk and by `c`:

| `c` | kill | suspend | end |
|---|---|---|---|
| live cell | end it, remove its node | suspend it, keep its node | end it, remove its node |
| dead node | remove it | apply its children's policies (below), then remove it | remove it |

**Promotion in an end walk.** An end walk decides on the way down. A
child with the policy `promote`, whose parent is ending, is promoted
instead of descended into:

- The tree move is one step. It is rhizo-cap's `make`, linear in the
  child's subtree: the same cost as today's promotion, and measured in
  task 1.0.
- The cells of the promoted subtree stay under the walk's mark: the
  promoted child carries the mark until the walk has synced and
  unshared each of its cells. The walk does that with a second cursor
  over the promoted subtree, one cell per step, counted in the part like
  any other cell.
- Then it puts those cells back (D4) and clears the child's mark.
- No subtree's promotion is therefore one hold any more.
- Today, a parent with 65,000 single-cell `promote` children costs
  65,000 moves in one hold: about 1.8 G instructions, about 0.5 s, from
  `crowded_move`.

**Dead nodes in a suspend walk.** When the cursor comes to a dead node
`d`, every cell under it is already suspended (post-order). Its
children's policies apply then:

- A `promote` child is promoted, still suspended. Its snapshot stays in
  the reply; it is now a root.
- A `cascade` child's subtree is ended by an end walk opened on `d` (D5:
  a walk inside a suspend). The suspend walk waits for it. The
  snapshots of those cells are dropped from the reply, which lists them
  as ended.

**Why the cursor stays good.** Only walks change the shape of a closing
subtree (D1), and nested walks never overlap in action (D5). Each other
way a node can change:

- **A cell ending on another CPU** (it ran when the walk began): its
  node becomes dead.
- **A deadline inside**: it opens no walk unless it is a kill or an end
  inside a suspend walk (D5). The suspend waits for that walk and then
  moves its cursor (D5).
- **An outer walk**: it waits for this one to end (D5).
- **A move or a new child**: refused (D1).

**Cost of one step.** Lookups by identifier, each a binary search (16
steps at 65,536 cells). A removal may run `Tree::tidy`, which is
amortized: at most one `retain` over at most 2N nodes falls in a part.

## D3. Stopped: the pick takes a closing cell out (kernel)

No cell of a closing subtree runs once its walk has begun. That holds
for kills and ends too (decided by the coordinator): a killed cell must
not go on sending and writing.

**The check.** `WALKS`, an atomic count of open walks, lives in
`cell/sched.rs`. While it is 0, the pick pays one load and one branch,
and nothing else.

While it is not 0, a picked cell's domain is compared with the domains
of `Shared::closing`, a short list of `(top, domain)` pairs:

- **Another domain:** one comparison per open walk, and the cell runs.
- **The same domain:** the pick looks the cell up in the tree. It does
  so under the sockets' lock, through the tree the host lends for the
  run (`handles::lent`, as system calls read it). The lock order, the
  host's lock then the sockets', is the one `wake_all` already uses. It
  walks at most 16 parents.
- **Under a closing top:** the cell is filed as stopped (below), and the
  CPU picks again.

A cell of the same domain outside the subtree pays that lookup at each
pick while the walk is open: up to 16 binary searches, about 1 k to
2 k instructions. A stopped cell pays it once. No byte is added to any
live or parked cell (`live.rs` is not changed).

**Where stopped cells go.** A stopped cell is put among the scheduler's
sleepers with the wake time `u64::MAX`, at the back of their list: no
copy, no shift. `next_wake` ignores that time. The walk finds the cell
there as it finds any sleeper, through the scheduler's hints, with
`take_cell`. No new container and no new lookup.

**A risk measured first (task 1.0).** The sleepers' list is a `VecDeque`.
Taking a cell from its middle shifts the shorter side. With 65,000
stopped cells taken in the walk's order, not the list's, one end could
move up to about 0.75 MiB (24-byte entries) instead of costing 2.5 µs.
Task 1.0 measures a kill with all 65,000 cells stopped among the
sleepers. If the shifts show, the order changes before task 3.1 is
written. Either the walk takes the stopped cells of its part in the
list's order, or a stopped cell's entry is left as a hole that the next
compaction drops, as the tree's gone nodes are.

**Room for them.** At its mark, before anything is stopped, the walk
reserves room in the sleepers' list for every live cell then (8 bytes a
cell, 2 MiB at 261,120 cells). It does so on the host's CPU, with
`try_reserve`, outside the shared lock:

- Stopped cells are cells of closing subtrees, which grow by nothing.
  Every closing subtree was marked after its reservation. So a push at
  the pick always has room: the pick never allocates.
- If the reservation fails, the walk is refused before its mark ("no
  memory"), and nothing has changed.
- If a pick ever found no room despite that, it would run the cell for
  that slice instead and count it in a debug counter. It cannot fail.

**Every way back to a CPU goes through the pick:**

- wakes, sleepers whose time comes, answers from the network and the
  disk, and the notices of a parked cell all go to a run queue first;
- `Gangs::join` makes the same check before a CPU joins a gang.

**Cells running when the walk begins.** The walk's first part looks at
what each CPU runs: at most `MAX_CPUS` cells, gangs included. Each CPU
running a cell of the subtree gets a wake-up, as `Host::take` sends
today. The CPU gives the cell back at its next interrupt, at the latest
at the end of its slice (10 ms). A gang stops when its last CPU leaves
it, within that bound. So a cell of the subtree runs at most one time
slice after the walk begins.

**The tests:**

- a gang on two CPUs under a closing top;
- `switch_insns` before and after, which must come out level.

## D4. Who puts cells back

**Kill and end walks** put back only the cells of promoted subtrees
(D2): every other cell they stopped ends.

**A suspend walk** keeps in `Walk::kept` the cells whose suspend is
refused: the snapshot does not fit, or the cell holds an `O_PATH`
handle descriptor. Its last parts:

1. clear the mark;
2. put back the cells of `kept`;
3. put back the stopped cells under its top, from the back of the
   sleepers' list, in parts of 512.

The order is that one so that a cell put back is not stopped again.
Under an outer mark, a cell put back is stopped again at its next pick,
as it should be (D5).

**A walk given up.** A part may find no memory for its own records (the
list of snapshots, the reply). The walk then ends as above. The
snapshots taken so far stay with the host, and the reply says it was
given up and lists them.

## D5. Walks that meet (decided by the coordinator: no taking over)

**One rule.** A walk marks its top at once. If walks are already open
inside its subtree, its cursor waits for all of them to end, and only
then starts. A waiting walk takes no turn.

**Inside a closing subtree,** only two walks may open:

- a kill or an end inside a suspend walk;
- an end walk of a dead node that the suspend itself reaches (D2).

Anything else is refused as busy:

- a kill, suspend or end inside a kill or end walk;
- a suspend inside a suspend.

A cell ending inside a closing subtree opens no walk: its node becomes
dead (D1).

**From above, kill or suspend.**

- Everything below stops at the outer mark, and no new walk opens below
  it.
- The inner walks end by themselves, each with its usual answer.
- Cells an inner suspend puts back are stopped again by the outer mark.
- The outer walk then finds those cells ended or suspended. Nothing
  passes from one walk to another, and the work lost is bounded by what
  was already going on.
- A kill from above still wins in the result: once it has run, nothing
  of the subtree is left.

**A kill or end inside a suspend** is an ordinary walk, and the suspend
waits for it. When it ends, if the suspend's cursor is inside the
subtree that ended, the cursor first moves to that subtree's top's
successor. Snapshots the suspend took there are dropped from its reply.
The suspend keeps no list of kill tops, which would have no bound with
many deadlines.

**Deadlines.** `control/budgets.rs:81` calls both walks. It now opens a
walk, by the same rule, and records `expired` when the walk ends. A
deadline that meets a busy subtree is spent anyway, with an `expired`
record saying it was left to the walk that was open. A suspended cell
resumes with it spent, as today.

**Turns.** A part belongs to the turn of the host's loop, not to one
walk: one part per turn in all. The open walks that are not waiting take
turns at starting it, round robin. When a walk ends, or has nothing left
to do, before the part's 512 cells or 5 ms, the next open walk goes on
within the same part. Otherwise a domain whose cells keep exiting above
one child each would open a stream of tiny end walks, each worth a turn,
and a host's `kill --tree` would wait behind them. Test: a kill of 4,000
cells beside a domain that does that ends in as many parts as it would
alone, give or take one.

**The wrappers.** `Host::kill_tree` and `Host::suspend_tree` remain, and
run every part at once.

- They are for the in-kernel tests.
- `cell/held.rs` (a bundle load that fails half way) also calls
  `kill_tree`, on members it placed moments before. They have never run
  and have no children, so each is one step.
- The control kernel, the expiry and `settle` (end walks) go by parts.

## D6. The bound of one part

**Where parts run.** On the boot CPU, in the host's loop: the control
kernel's request loop, and `Host::run` in the tests. A part takes the
host's lock and the sockets' lock per cell, as one end or suspend does
today, never across the part. Other CPUs run cells between those holds.

**Size.** No part goes on to another cell after 512 cells for a kill or
end, after 64 for a suspend, or after 5 ms (the clock is read after each
cell). A part always does at least one cell.

| | Instructions per part | Time on CI's hosts |
|---|---|---|
| kill or end | about 6.4 M | about 1.3 ms |
| suspend | about 5.1 M | about 0.4 ms |

One `tidy` at most falls in a part: about 1.3 M instructions at the
bound.

**One cell is not split.** One cell's own suspend or end can be long.
It grows with its pages: a suspend moves its frames, without copying
them, at about 5 ns a page (`cell.suspend_us`: 10 µs for the 8 MiB
`ballast`, 2,048 pages, on CI). The largest cell we run fills a 1 GiB VM
(the `ktest-node` and `ktest-packages` kernels); its suspend is about
1.3 ms. Task 4.2 measures it, and that is the limit we write down.

**The rest of the loop's turn.** It reads requests, reaps, expires
(which only opens walks now), flushes output and audits. None of these
grows with the walk.

**Between parts.** The loop does not return for the next part until it
has run cells for at least as long as the part took. A walk therefore
takes at most half of the boot CPU, and none of the others. On a VM
with one CPU, other cells keep half of it.

**Example.** 65,536 cells take 128 kill parts: about 170 ms of the boot
CPU on CI, spread over twice that time.

## D7. What the host and the audit log see half way

**The host.**

- `ps --tree` shows the cells not yet reached, stopped, under a top
  marked closing.
- Dead nodes are not listed: their cells have ended.
- A request on a cell inside is refused "closing", except the walks D5
  lets open.

**The audit log.** Two records per walk, none per part:

- at the start: `kill cell N: closing`, `suspend cell N: closing` or
  `end cell N: closing`. There is no count yet, because nothing counts
  the subtree before the walk does;
- at the end: how many cells were ended, suspended, promoted or refused.

The expiry's `expired` record comes at the end, as today.

## D8. `suspended` and the other host lists

The walk merges no sorted identifiers itself (decided by the
coordinator). #504 joins `held_cpu` and the frames set aside into
`suspended`, and task 1.6 of `count-inherited-memory` gives it a search
that is not linear. This change comes after both and uses that search
for each cell.

## Alternatives

- **A queue of the whole subtree, built in parts.** Up to 256 KiB that
  may not be had, and 128 parts before the first cell is acted on.
- **Stopping cells by walking the subtree at the start.** That is the
  same 11 ms hold this change removes.
- **Cells keep running between parts.** A killed cell would go on
  sending and writing for the whole walk, and a suspend would not return
  the subtree as of one moment.
- **Each live cell keeping its ancestors (`Live::above`).** 64 bytes in
  every live and parked cell, 16 MiB at 261,120 cells, for a check made
  only while a walk is open. The pick reaches the lent tree instead.
- **A new list of stopped cells.** A growing `Vec` would copy up to half
  a MiB under the shared lock, and could fail there. The sleepers' list,
  with room reserved at the mark, does neither.
- **One walk taking over another.** Results would have to pass between
  walks, and a list of kill tops would have no bound. Replaced by the
  wait (D5).
