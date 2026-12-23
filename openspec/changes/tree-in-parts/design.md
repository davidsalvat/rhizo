# Design

## Context

`Host::kill_tree` and `Host::suspend_tree` (`kernel/src/cell/tree.rs`)
list the subtree with `Tree::subtree` (breadth first, one look per
child), then end or suspend each cell, all in one hold of the host. They
are reached from:

- the control kernel's `kill --tree` and `suspend --tree`
  (`control/tree.rs`);
- the deadline expiry (`control/budgets.rs`, `expire`);
- a bundle load that fails half way (`cell/held.rs`, members not yet
  placed);
- the in-kernel tests.

Measured on main (item 3 of `park-idle-cells` D9):

| Step | Cost |
|---|---|
| `subtree` of 65,000 cells | 11 ms |
| `subtree` at the bound | 58 ms |
| one end | about 12.5 k instructions, 2.5 µs (`crowded_kill`, CI) |
| one suspend | about 80 k instructions, 6 µs (`crowded_suspend`, CI) |

## D1. Closing: the mark and what it refuses (`rhizo-cap`)

**The mark.** A walk's first act sets `closing` on its top node. This is
one bit of plain data in `Tree`. It is never in a snapshot: a snapshot
of a closing cell is taken only by the walk, which clears the bit at its
end.

**Finding the top.** `Tree::closing_top(id)` walks up the parents, at
most 16 levels (`DEPTH_MAX`), and returns the closing top above `id`, if
there is one. Only the calls below use it; no hot path does.

**What is refused** under a closing top, the top included, with
`Error::Closing`:

- `insert_child`, `add_module` and `add_copies`: no child, module or
  copy is made there. A cell's own request (`spawn`, `fork`, a copy of a
  template) gets `EAGAIN`; the host's `run --parent` and `fork` get
  "closing".
- `reparent` with either end inside: nothing moves in or out.
- `set_limits`, `set_egress` and the CPU set of a node inside. Each is
  one more way to change what the walk is acting on; they are refused
  rather than ordered against the walk.

**Ends inside.** A cell of a closing subtree that ends for any other
reason (exit, a fault, a single `kill`) keeps its node as a *dead* node:
`Node::dead`, no cell behind it, its children still under it. Its
promotion policy does not apply. Its charges stay on its parent until
the walk removes the node. Its finished record goes out at once, as
today. So only the walk removes nodes of a closing subtree (D2).

## D2. The cursor (no queue)

The tree has `parent`, `first_child` and `next_sibling`. A post-order
walk needs only:

- `cursor`: the node to act on next;
- `top`: the node where the walk ends.

**Start.** From `top`, follow `first_child` down to a node with no
children. That node is the first cursor.

**One step.** Before acting on the cursor `c`, take its successor:

- if `c == top`, there is none;
- else, if `c` has a next sibling `s`, it is `s`'s first leaf (down
  through `first_child`);
- else, it is `c`'s parent.

Then act on `c`. A kill ends it and removes its node: it has no
children by then, because they came before it. A suspend leaves the node
in place. The cursor becomes the successor.

**Why the cursor stays good.** Only the walk changes the shape of a
closing subtree (D1). Here is each other way a node could change:

- **A cell already ending on another CPU** (it was running when the walk
  began): its end makes the node dead (D1). The walk reaches the dead
  node, removes it and reports nothing more for it.
- **A deadline inside** (D5): it never removes nodes. A suspend deadline
  inside is left to the walk. A kill deadline inside a suspend walk
  becomes part of that walk.
- **An outer walk** (D5): it takes the inner walk over. The inner cursor
  is dropped, and the outer cursor reaches the inner subtree as it
  stands, dead nodes and all.
- **The host's `kill` of a single cell inside**: the node becomes dead.
- **A move or a new child**: refused (D1).

**Cost of one step.** A few lookups by identifier, each a binary search
(16 steps at 65,536 cells). A step that removes a node may run
`Tree::tidy`. That is amortized, and at most one `retain` over at most
2N nodes falls in a part.

## D3. Stopped: picking takes a closing cell out (kernel)

No cell of a closing subtree runs once the walk begins (decided by the
coordinator: for a kill too, so that a killed cell does not go on
sending and writing while the walk lasts).

**The check, and its cost.** `WALKS`, an atomic count of open walks,
lives in `cell/sched.rs`.

- While it is 0, picking pays one load and one branch, and nothing
  else.
- While it is not 0, a picked cell is checked against the closing tops,
  `Shared::closing`, a short list. The check uses `Live::above`: the
  identifiers of its ancestors, at most 16, kept on the live cell (not
  in its snapshot). `above` is written where the host already writes
  `pid` and `domain` into a live cell: when the cell is made, resumed or
  copied, and in `Host::sync` after a move or a promotion. A move calls
  `sync` for every cell of the moved subtree, so `above` changes in the
  same step.
- A cell under a closing top is taken out of the queue into
  `Shared::stopped`, and the CPU picks again.
- So each cell is passed over once, not once per pick: 65,536 runnable
  cells under a closing top cost one check each, and are then out of
  every queue.

**Every way back to a run queue goes through the pick.**

- Wakes, sleepers whose time comes, answers from the network and the
  disk, and the notices of a parked cell all put the cell into a run
  queue. It is checked when it is next picked.
- `Gangs::join` (a gang's threads on other CPUs) does the same check
  before a CPU joins a gang.

**Cells running when the walk begins.** The walk's first part looks at
what each CPU runs: at most `MAX_CPUS` cells, among them the gangs'.
Each CPU running a cell of the subtree is sent a wake-up, as
`Host::take` does today for a claimed cell. The CPU gives the cell back
at its next interrupt, at the latest at the end of its slice (10 ms).
Back in the scheduler, the cell is filed and checked at its next pick.
A gang stops when its last CPU leaves it, within the same bound. So no
cell of the subtree runs later than one time slice after the walk
begins.

**The tests:**

- a closing subtree with a gang running on two CPUs: neither CPU runs
  it one slice after the walk began;
- `switch_insns` before and after: the target is level, the one load
  only.

## D4. Who puts cells back

`Shared::stopped` holds cells taken out by the pick. The walk holds the
cells it took itself, whose suspend was refused, in `Walk::kept`. Two
cases refuse a suspend: the snapshot does not fit, or the cell holds an
`O_PATH` handle descriptor.

**At the end of a suspend walk**, its last part:

1. clears the mark;
2. puts back every cell in `kept`;
3. puts back every cell in `stopped` under its top (one pass over
   `stopped`).

The order matters: a cell put back is not stopped again. These cells
run again; the reply lists the cells suspended. Both passes go by parts
too, 512 cells a part.

**A walk taken over** by a kill from above (D5) puts nothing back: the
kill ends those cells, its own `kept` included.

**A walk given up.** A part may fail to get memory for its own records
(the list of snapshots, the reply). Then the walk ends as at its normal
end, putting back every cell. Snapshots taken so far stay with the
host. The reply says it was given up and lists them, so the host can
resume them.

**Kill walks** put nothing back: every cell they stopped ends.

## D5. Several walks, nested walks, deadlines

**The rule.** Open walks always have disjoint subtrees. A new walk on
node `x` meets the open walks like this:

| Open walk at `t` | `x` disjoint | `x` is `t` or above it | `x` strictly inside |
|---|---|---|---|
| kill | both open | a new kill takes `t`'s walk over; a new suspend is refused, busy | busy |
| suspend | both open | a new kill takes it over; a new suspend takes it over | a new kill is added to the suspend walk; a new suspend is busy |

**Taking over.** The new walk's cursor starts from its own top.

- The walk taken over is closed. Its cells stay stopped under the new
  mark, and its request is answered:
  - a kill taken over by a kill: answered `Ok` once the new walk has
    passed `t`, because its subtree did end;
  - a suspend taken over by a kill: answered "closing: ended by a kill
    of cell N". The snapshots it took are ended by the new walk, which
    finds those cells suspended.
  - a suspend taken over by a suspend: its snapshots pass into the new
    walk's result. It is answered with them, marked "taken over by cell
    N".

**A kill inside a suspend walk** (the kill wins, decided by the
coordinator). The suspend walk keeps a short list of kill tops. A cell
under one of them is ended instead of suspended; one already suspended
there is ended as a suspended cell. That kill's request is answered when
the walk passes its top. Its cells were already stopped.

**Deadlines.** `control/budgets.rs:81` calls both walks. It now starts a
walk and records `expired` when the walk ends. A deadline of a cell
inside an open walk:

- a kill deadline inside a suspend walk: added as above;
- a suspend deadline, or anything inside a kill walk: left to the walk,
  with an `expired` record saying so. The cell's deadline is spent
  either way. A suspended cell resumes with it spent, as today.

**Turns.** Open walks take turns, round robin: one part per turn of the
host's loop in all. Many deadlines expiring in one turn open many walks,
and they still take one part per turn between them.

**The wrappers.** `Host::kill_tree` and `Host::suspend_tree` remain, and
run every part at once.

- They are for the in-kernel tests.
- The control kernel and the expiry go by parts.
- `cell/held.rs` (a bundle load that fails half way) also calls
  `kill_tree`, on members it placed itself moments before. They have
  never run and have no children of their own, so each is one part, and
  it keeps the wrapper.

## D6. The bound of one part, in time

**Where parts run.** On the boot CPU, in the host's loop: the control
kernel's request loop, and `Host::run` in the tests. A part takes the
host's shared lock and the sockets' lock per cell, as one end or suspend
does today. It never holds them across the part. Other CPUs run cells
between those holds.

**Size.** A part ends after 512 cells for a kill or 64 for a suspend,
or once 5 ms have passed (the clock is read after each cell), whichever
comes first, and always after at least one cell.

| | Instructions per part | Time on the CI hosts (2.5 µs / 6 µs a cell) |
|---|---|---|
| kill | about 6.4 M | 1.3 ms |
| suspend | about 5.1 M | 0.4 ms |

The 5 ms stop keeps a part under 10 ms on a host up to 4 times slower
than CI. One `tidy` falls in a part at most (D2), about 1.3 M
instructions at the bound.

**The rest of that turn.** It reads requests, then reaps and expires
(`expire` only starts walks now), then flushes output, then audits. None
of these grows with the walk.

**Between parts.** The loop does not return for the next part until it
has run cells for at least as long as the part took. So a walk takes at
most half of the boot CPU, and none of the others. On a 1-CPU VM, other
cells keep at least half of it.

**Example.** 65,536 cells take 128 kill parts: about 170 ms of the boot
CPU on CI, spread over twice that.

**The tests:**

- another domain's cell keeps getting its slices while 4,000 cells are
  killed;
- `cell.tree_kill_part_insns` and `cell.tree_suspend_part_insns`: one
  full part each, in a crowded host.

## D7. What the host and the audit log see half way

**The host.**

- `ps --tree` shows the cells not reached yet, under a top marked
  closing. They are stopped.
- Dead nodes are not listed: their cells have ended.
- Requests on cells inside are refused "closing", except a kill (D5).

**The audit log.** Two records per walk, none per part:

- at the start: `kill cell N: closing`, or `suspend cell N: closing`.
  It carries no count: nothing counts the subtree before the walk does;
- at the end: the count ended or suspended, refused and taken over.

The expiry's `expired` record comes at the end, as today.

## D8. `suspended` and the other host lists

The walk does not merge sorted identifiers itself (decided by the
coordinator). #504 joins `held_cpu` and the frames set aside into
`suspended`, and task 1.6 of `count-inherited-memory` gives it a search
that is not linear. This change comes after both and uses that search
for each cell.

## Alternatives

- **A queue of the whole subtree, built in parts.** Up to 256 KiB that
  may not be available, and 128 parts before the first cell is acted on.
- **Stopping the cells by walking the subtree at the start.** That is
  the same 11 ms hold this change removes.
- **Cells keep running between parts.** A killed cell would go on
  sending and writing for the whole walk, and a suspend would not
  return the subtree as of one moment.
