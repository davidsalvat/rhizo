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
| a cell with 65,000 cascading descendants exits | 185 to 194 ms of ends, in one hold (task 1.0) |
| a cell with 1,024 single-cell `promote` children exits | 2.7 to 3.0 ms (task 1.0) |
| a cell whose one `promote` child has 65,023 below exits, every promoted cell ended for want of memory to unshare (D21) | 4.9 to 5.5 s, in one hold (task 1.0) |
| the same, every promoted cell kept | 49 to 54 ms at 8,129 cells, 5.3 to 6.3 ms at 1,000; about 0.45 s at 65,024, extrapolated (task 1.0) |
| a cell with 64 `promote` children of 1,015 cells each exits, every promoted cell ended | 5.0 s, in one hold (task 1.0) |

Task 1.0 measured these on main (run 51889348435: x86_64,
`qemu-microvm` with `-m 8192M`, an EPYC 9V74 runner, two rounds; the
probe's kernel is not merged). The tree is the largest one the bounds
allow at that depth: 64 children of one cell, each with 1,015 leaves,
65,024 cells in all (`CHILDREN_MAX` is 1,024). Building it takes about
800 s, 12 ms a cell; that is the probe's own cost (each cell is forked
and run into its sleep through the host), and it is not counted in any
figure.

**What the promotions measured.** The first figures (run 51889348435)
were taken as the cost of keeping a promoted subtree, about 76 to 79 µs
a cell. They were not: the probe's template was not published and its
cells had 28 KiB each, so not one promoted cell could take private
copies of what it shared (D21), and each one ended. Counted since (runs
51904625788 and 51910917876 on a Xeon 6975P-C, 51921514029 on an EPYC
9V74; the handles' check refused none, `unshare` refused all), the 5 s
is the host held while it ended 65,025 promoted cells one by one, each
in its own turn of `settle`'s loop:

| Part of that end, 65,025 cells (EPYC 9V74) | Time | A cell, at 1,000 and at 65,025 |
|---|---|---|
| the promotion's own step: unshares tried, syncs, requeues | about 0.45 s | flat |
| `Tree::end` of each ended cell | 1.5 s | 1.6 µs, 23 µs: each removal moves the node vector |
| `sync_up` of its parent | 1.6 s | 1.8 µs, 24 µs: `Scheduler::find_mut` scans every sleeper on a miss (#532) |
| the rest of that cell's turn | 1.3 s | grows; not placed yet |
| `retain` of the pending ends | 0.6 ms | not the cause |

Both cases are real, and both are bounded by D2 and D6: cells kept
(published template, or room for the copies) and cells ended for want
of memory. With room (256 KiB a cell) every cell is kept: 4.6 µs a cell
to unshare, 0.3 µs to sync, 0.5 to 1.1 µs for `public_frames` (it grows
with the published template, not with the tree), about 6 µs a cell in
all. The one step that grows with the subtree is the tree's: one
`Tree::end` promoting one child with 65,023 below takes 51 ms on the
host (`rhizo-cap`, release), of which 18 ms is `subtree` of the
promoted child, 9 ms the narrowing of its cells' policies and 22 ms
their depth, domain and numbers; the cells that end with it take 2 ms.
D2 takes all of that out of the step.

There are three kinds of walk:

- **kill**: `kill --tree`. Every cell ends, whatever its policy.
- **suspend**: `suspend --tree`.
- **end**: a cell that ended with descendants. Each descendant's policy
  for its parent's end applies.

The same machinery runs all three.

## D1. Closing: the mark and what it refuses (`rhizo-cap`)

**The seal, then the mark.** A walk's first act *seals* its top: the
bit `sealed` on its node, plain data in `Tree`. Everything below D1
refuses is refused from the seal on, but no cell is stopped. The walk
then waits for the walks open inside it, and counts (D3, D5). Its mark
sets `closing` beside it, and from then on the cells stop (D3). A walk
small enough for one turn seals and marks in that turn. Neither bit is
ever in a snapshot: only the walk snapshots a cell under them, and it
clears both at its end.

The bits live in the node at no cost in bytes: `module` and `moduled`
are two `bool`s today, and become one flags byte with `sealed`,
`closing` and `pending` (D5). `Node` stays at 64 bytes.

A cell that ends under a seal leaves a dead node, as under a mark, so
the cursor's count stays good.

**Finding the top.** `Tree::closing_top(id)` walks up the parents, at
most 16 (`DEPTH_MAX`), and returns the sealed or closing top above `id`,
if any, outermost first.

**What is refused** under a sealed or closing top, the top included, with
`Error::Closing`:

- making a child, module or copy (`insert_child`, `add_module`,
  `add_copies`). A cell's own request gets `EAGAIN`; the host's
  `run --parent` and `fork` get "closing".
- `reparent` with either end inside, or of a cell with a walk's top
  below it: its cells would change domain under the walk.
- a resume inside (`rekey`): the walk counted the cells that are live.
- `set_limits`, `set_egress`, `set_net`, `set_on_parent_end` and a CPU
  set on a node inside: an end's count relies on them (D2).

**Ends inside: dead nodes.** A cell of a closing subtree may end for
another reason: it exits, it faults, or the host kills that one cell.
Then it keeps its node as a *dead* node (`Node::dead`, no cell behind
it, its children still under it), and:

- its finished record goes out at once, as today;
- its charges stay on its parent until the node is removed, and so does
  what the host had set aside for it (kept by the host per dead cell);
  a parent that ended too, dead or waiting for a walk below it (D5),
  takes over what is left of its child's;
- its policy for its children applies when the walk reaches the node
  (D2), not before.

So only walks remove nodes of a closing subtree, and only walks move
nodes out of it (D2).

## D2. The cursor (no queue)

**The common case opens no walk (corrected in task 3.2a).** A cell that
exits above at most a part's nodes (512) has them ended or promoted in
`settle` itself, by one `Tree::end`, as today. `settle` looks at no more
than 513 nodes to know. So what `run`, `ps` and a waiting parent see at
once does not change for them, and `crowded_end` and `crowded_kill` stay
level. Above more, `settle` ends none itself and opens a walk: a first
part done there would remove nodes before the walk knows whether a child
is promoted, and so change that child's share (below).

**A cascade goes as a kill (task 3.2a).** An end walk that keeps every
node dead until its last act has all of them to remove in one
`Tree::end`. Over 65,064 dead cascading nodes that one act took 42 to
67 ms on the host (41.8, 44.8, 46.0, 46.4 and 66.7), against a part of 5.
Removed one by one, children first, they took 28 to 37 ms in all, the
longest 512 of them 0.62 to 0.66 ms in four rounds and 4.4 ms in a
fifth, which is not explained. Keeping the nodes matters only to
the shares of promoted children. So the walk of an end first counts,
under the seal, in parts, and looks for a `promote` cell below its top:

- **none**: the top's node dies under its seal, and the walk goes on as
  a kill's (3.1): marked, each cell ended and each node removed.
- **one or more**: they are promoted first, in one step, and the rest
  goes as a kill's (below, task 3.2b). The kill's cursor is set after the
  step: the first cell it would come to may be one that leaves.

**While it counts, the cells below stand still (decided by the
coordinator in task 3.2b2).** An earlier version let them run until the
count was over, below a parent that had ended and was reported so. How
long depended on the other walks open. Now the end seals and marks its
top in one act, before the count, so no cell runs below an ended parent
past the slice it is in (D3). The price is that promoted cells stand still
for the count too. They miss nothing: what wakes a stopped cell finds it
where it lies (D3), its sleep ends and its deadline runs meanwhile, and
standing still is no CPU time.

- **The table comes before the count**, so its room is a bound: the limit
  of cells below the top, and the top, or all the cells that live if those
  are fewer. The seal keeps the subtree within its limit.
- **Without memory for that table** they run until the count, which asks
  for a table of the exact size, as a kill does (D3). Without that one
  either, the end promotes none (below).

Meanwhile nothing is made, moved or copied below the top, nor moved out of
it (D1). The top's node still looks alive, and its end holds the CPU time
it used and what was set aside for it.

**An end below a top that counts waits** as one above a walk does: were
its node dead, the end above could not be applied whole. It is asked again
as soon as the count is over. A cell refused a child meanwhile (`EAGAIN`)
can ask again if it is promoted. If there is no memory for the walk's record, the end is
applied whole.

The tree has `parent`, `first_child` and `next_sibling`. A post-order
walk keeps only `cursor`, the next node to act on, and `top`.

- **Start.** From `top`, follow `first_child` down to a node with no
  child.
- **Step.** Before acting on the cursor `c`, take its successor:
  - none if `c == top`;
  - else, if `c` has a next sibling `s`, the first leaf under `s`;
  - else, `c`'s parent.
- **Act** on `c`, by the kind of walk and by `c`:

| `c` | kill | suspend |
|---|---|---|
| live cell | end it, remove its node | suspend it, keep its node |
| dead node | remove it | apply its children's policies (below), then remove it |

An end takes two: a suspend's cursor that acts on nothing and counts,
then, once the promoted cells left, a kill's.

**Promotion first (decided by the coordinator; corrected in task 3.2b).**
Promotion is not split by child. A promoted cell's weight is its part of
every sibling's along its path (`Tree::part`), and caps, room and `unfit`
are decided for all the children promoted together: a walk that removed
cascade siblings first would give other shares. An earlier version
therefore ended the cascade cells first, kept their nodes dead, and
removed them all with the top in one last `Tree::end`. That act cannot
hold a part's 5 ms: on the host, with 65,024 dead cascading nodes, it took
21 to 24 ms beside one promoted child, and 30 to 37 ms with 6,400 more
that were refused. The shares need the siblings' nodes, not their end, so
the order is now the other one: `Tree::promote_below` promotes out of the
subtree while it is whole, and then the rest goes as a kill's. Promoted
cells gain by it too: they no longer stand still while the cascade ends.

*What the count notes* (`Kept`), as it passes each node in post-order:
for each `promote` cell with none like it above it in the subtree, how
many nodes its subtree has and what they took of a network budget above;
for each cell that ends above such cells, how many there are, its cap and
its children's weight. This needs the sealed subtree alone, so D1 also
refuses a new `on_parent_end` and a new network budget there.

*What the step does*, one act with nothing between its parts:

- **It decides for all before it unlinks any**: caps, weights, room and
  who is unfit. What lies outside the seal is read there, as it may have
  changed since the count: the weight left to the root and whom it owes
  it to, the parts down to the top, the capped ancestor and its room. A
  dead child of that ancestor holds no place: the top's own, among them,
  goes to a promoted cell, as with one `Tree::end`, so the ancestor can
  have one child more than `CHILDREN_MAX` until the kill removes the top.
- **It moves the budget with the cell.** What a promoted cell reserved
  leaves the top, and every cell from it down to the promoted one, in the
  same step as it leaves the cells above. So nobody is offered more, at
  any part, than one `Tree::end` would leave them, and the top's removal
  gives back only what is left.
- **It leaves the unfit where they are**, with their reasons in a list in
  the walk's order. The kill ends them, each with its audit line, in its
  parts.
- **It names who hands down a cap's debt** (`Ended::owed`) for the cells
  it promoted alone, each with the number that share it, the unfit
  included, as today. `hand_down` skipped the unfit because they were
  gone; now they are still there, so they are not listed.
- **It changes nothing without memory.** The end is not refused: the
  cells that were to be promoted then end with the rest, with "no memory
  to keep it" as their reason. The same if the count has no memory for
  its notes, or there is no table for its cells to stop in. Waiting for
  memory instead would leave the cells below standing still, or running,
  for as long as others hold it.
- **It seals and marks each promoted top** itself, so none of its cells
  runs between the step and its walk.

*Its bound* grows with the cells noted and their siblings, not with their
subtrees. On the host (`rhizo-cap`, release, a loaded machine, five
rounds), beside 64 groups of 1,015 cells:

| Noted | Promoted | The step |
|---|---|---|
| 6,400 | none: no weight left | 0.16 to 0.20 ms |
| 64,960 | none: no weight left | 1.3 to 1.7 ms |
| 2,000, under a capped ancestor | 1,024 (`CHILDREN_MAX`) | 0.43 to 0.48 ms |
| 1,024 real cells in the kernel, to the host | 1,024 | 0.3 to 0.4 ms |
| the same, a network budget above | 1,024 | 0.7 to 1.1 ms |

The step grows with the number promoted. Task 3.2b3 cuts it into batches.
The count took 7 to 10 ms in all, in parts.

What the step does for each promoted cell:

- **at once, what needs every node or can refuse**: its weight and cap,
  its place under its new parent, its domain opened, its charges taken,
  and the numbers of its subtree reserved (a first pid and a count, so
  that no `join` can fail later). Nothing that can refuse or widen comes
  later.
- **leaves to the promoted subtree's own walk** what is fixed by then
  and per cell: the depth shift, the domain and the number of each cell,
  and the narrowing of each one's policy. A pending record on the
  promoted top holds them, so the step grows with the tops, not with
  their subtrees. `subtree` of the promoted child (18 ms of the 51) is
  not taken there either: the second walk goes over it. How many numbers
  to reserve is what the count noted: under the seal only its walk removes
  nodes, so it holds.
- **makes it the top of a walk of its own**, which goes on over its
  subtree, one cell per step, counted in the part like any other cell.
  That walk applies the pending record to each cell, syncs and unshares
  it, and ends a cell that cannot take its copies, with those under it,
  as `unshare` failing does today; the same for a cell found unfit
  there. Each dead node that moved with the subtree (a cell that died
  there under the seal) keeps its charges until that walk comes to it
  and ends what is below it. Then it puts the cells back (D4) and clears
  the mark.

**What lags, and its one reader.** Until its walk passes, the depth,
domain, number and cap (all a promotion narrows of a policy) of a cell
under a pending top are read through one function, `Tree::standing`,
that applies the record (at most 16 steps up; one test while there is no
record). The raw fields are private to `rhizo-cap`, so a new reader
cannot read them wrong. Every reader from outside the sealed subtree either goes through
that function or is refused with `Closing`: `ps`, grants and the
exposure check with a cell in it as target, signals and notices to it,
the card's egress check and frames for its connections, the
accelerator's domain, the charges of its suspended cells, audit
records. For a policy, the stricter of old and new holds while it lags.
An `end`, `promote` or `reparent` that meets a pending top is refused
with `Closing`, as for an open walk, and never forgotten. The property
test checks, at every part and for every cell, that the function's
answer is what one `Tree::end` gives at once, and at the end the fields
themselves, but for the numbers in a new domain (next).

**The bookkeeping left to the walk, measured (task 1.4, with the step of
then).** On the host (`rhizo-cap`, release, a 2.1 GHz Xeon with other
builds running, five rounds), one promoted child with 65,024 cells below
it, no cap narrowed: one `Tree::end` takes 14.0
to 16.6 ms, the step 0.34 to 0.50 ms. Its walk applies the record in 24
to 25 ms in all, the longest 512 cells in 0.27 to 0.39 ms.
The step asks whether another walk is open below its top with one pass
over the nodes, and only when more than one top is sealed: a list of the
tops would need memory at the seal, which a kill cannot wait for (D5).

**Numbers in a new domain (corrected in task 1.4).** `Tree::end` numbers
a promoted subtree breadth first, and a look up its parents does not
find a cell's place in that order. So the cells below the top take the
reserved numbers in the order the walk passes them, children first; the
top has the first. Until then a cell has no number there: the function
says so (`None`), and nobody finds the cell by the number it had in the
domain it left, nor by one it does not have yet. Each cell gets one of
the numbers `Tree::end` would give its subtree. A promotion numbers its
cells again today too; only the top's number (1) is fixed.

**A suspended cell under a pending top is not resumed** until the record
is dropped: `Tree::rekey` refuses it, and the resume is refused as every
request inside a closing subtree is (D7).

**The record's order.** The walk applies the record children first and
marks each cell applied. A mark stands for all below it, so a look up
stops at the first mark or at the top. A cell with one below it that
still waits is refused, and the record is not dropped while a cell
waits. The dead nodes below the top are applied like the others, and
removed once the record is dropped: a child that one of them promoted
before that, under a capped ancestor inside the subtree, would have the
record applied to it twice.

**In the kernel (task 3.2b2), the step and what follows it.**

- **One table.** The cells of the promoted tops stay in the table of the
  walk that promoted them, which is freed once that walk and the last of
  those tops are done. The tree's record names, for each top, the cell
  that ended (`Tree::promoted_from`): the pick and every wake find the
  table by it. While any top is out, no pick goes by the domain in a
  cell's own record (D3).
- **The exposure check is in the step** (`handles_admit_promoted`), before
  any cell runs or any other request is read. A top it refuses keeps its
  place, still stopped, and its walk ends its cells. So no former relative
  runs with a handle on a cell that left.
- **One walk goes over the promoted tops**, one after another, however
  many: it takes one turn among the open walks. For each cell it applies
  the record, gives it its quotas, and copies what it shared in the domain
  it left. Then it clears the top's mark and puts its cells back.
- **No memory for a cell's copies:** it is asked again for as long as the
  walk that ends the rest is open, since that frees memory. After that the
  cell ends, with those below it.
  That other walk does not wait for this one, so this always comes to an
  end; the tops behind it wait until then.
- **A cell's narrowed policy** is a small allocation from the kernel's
  heap, which has frames of its own that cells' memory cannot take, so
  the walk is never held there by cells that keep memory full. Only the
  host tests make it fail, to show that nothing changed then.
- **An audit line for each cell not kept**, with its reason: no part of
  the cap or the weight, no room under the capped ancestor, the exposure
  check, no memory to keep it, no memory for its copies.
- **An end meanwhile.** Of a cell below a promoted top, or of the top: it
  waits until that top's walk is done, then goes as any other. Of an
  ancestor: it comes after the walks below it (D5).
- **A cap's debt** (`hand_down`) goes to the promoted cells in the step,
  with what was charged by then. A slice still running below the top at
  that moment is not in it: at most one for each CPU.

**How long promoted cells stand still:** from their parent's end until
their own walk has passed them.

**What stays charged meanwhile.** The frames of the cells the walk ends
are free at once. Their budgets go back up one cell at a time, and to the
parent only when the top is removed: until then a sibling of the top, or
its parent, may be refused a budget, with the same `EAGAIN` or `EDQUOT`
as for a full budget today.

**Ended or kept, the part's bound holds.** A part ends when its time is
up whether its cells were kept or ended for want of memory, so the 5 s
measured with every cell ended is bounded as well as the kept case.

**Dead nodes in a suspend walk.** When the cursor comes to a dead node
`d`, every cell under it is already suspended (post-order). Its
children's policies apply then:

- A `promote` child is promoted, still suspended. Its snapshot stays in
  the reply; it is now a root.
- A `cascade` child's subtree is ended by a kill walk opened on `d`,
  once its `promote` cells left (D5: a walk inside a suspend). The
  suspend walk waits for it. The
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

**The check.** `Shared::closing` holds the walks that stop cells: for
each, its top, the top's domain, whether its mark still stops cells, and
its table, sorted by domain, then top. The pick already holds the lock
`Shared` is behind, so with no walk open it pays one load and one branch
(an earlier version counted the walks in an atomic, `WALKS`, for the
same).

With a walk open, a picked cell's domain is looked up there first:

- **Another domain:** a binary search, and the cell runs. The domain
  looked up is the one in the cell's own record, which costs no lock.
  That record lags: a promoted subtree is in its new domain in the tree
  at once (D2), while its cells' records name the domain they left until
  the walk applies each. So while a walk is open over a promoted top
  (its top was marked before the host's own mark), no cell passes by its
  record: every pick looks up the tree. An earlier version did not say
  so, and such a cell would have run under its mark.
  The table is told of the tops before the tree promotes them (D2), or a
  pick between the two would find no walk in the new domain.
- **The same domain:** the pick climbs from the cell, at most 16
  parents, and looks each up among the domain's tops. It does so under
  the sockets' lock, through the tree the host lends for the run
  (`handles::lent`, as system calls read it). The lock order, the
  host's lock then the sockets', is the one `wake_all` already uses.
- **Under a marked top:** the cell is filed as stopped (below), and the
  CPU picks again at once, the host's lock let go in between. Under a
  sealed top the cell runs.

CPUs do not join a gang (threads of one cell on several CPUs) of a
closing subtree either, and its deadlines wake no idle CPU: the CPUs in
it leave as they are told to (below), and the last one gives the cell
back.

A cell of the same domain outside the subtree pays that lookup at each
pick while the walk is open: up to 16 binary searches, about 1 k to
2 k instructions. A stopped cell pays it once. No byte is added to any
live or parked cell (`live.rs` is not changed).

**Where stopped cells go (decided by the coordinator).** Stopped cells
go into a *stopped table*, reserved before a mark. It replaces the sleepers' list, which an earlier version of this design
used. Task 1.0 measured that list on the host, with the real
`rhizo_sched::Scheduler`: N cells asleep at `u64::MAX`, then
`remove(key)` for each of them.

| Order of the removals | 4,096 cells | 65,000 cells |
|---|---|---|
| the list's order | 41 ns each | 316 ns each |
| reverse | 46 ns | 380 ns |
| random (post-order against the order of the picks) | 269 ns | 12.0 µs (0.78 s in all) |
| from the middle out (the worst) | 433 ns | 19.9 µs (1.3 s in all) |
| the stopped table, random | | 274 ns |

`remove` shifts the shorter side of a `VecDeque`. Past a few thousand
cells that costs more than the end itself (2.5 µs). The walk cannot
take cells in the list's order: the tree needs post-order.

**One table per outermost walk, sized by an exact count.** An earlier
version (6ae37af) shared one table per domain. That table can fill:
- it lives until the domain's last walk ends, and places are never
  reused;
- so a domain whose walks overlap puts new identifiers into it without
  end while its members stay the same;
- the puts then pass the room, and cells of a killed tree go on
  running.

The coordinator proposed generations of tables instead: when a mark
finds too few places left, it adds a table, and a table is freed once
the walks that began on it have ended. Its count of tables has no good
bound, though. A long suspend whose sleepers wake one at a time, while
other walks churn, keeps one table alive per generation through a single
stopped cell in each. That is up to one table per stopped cell, each of
a domain's room, unless cells move between tables, and moving is what
this change removes.

What is kept instead (decided by the coordinator: seal, count, reserve,
mark), with one rule on walks that meet:

- **Sealed at once.** A walk larger than its peek (below) first *seals*
  its top. That is D1's refusals without stopping anything: no child,
  copy, module or move in or out, and no change of limits, egress or
  CPU set. Its cells keep running. A cell that ends under a seal leaves
  a dead node.
- **It waits, sealed, for the walks open inside it to end (D5).** Only
  then does it count, so it never counts around another walk's cells.
- **Counted, reserved, marked** (a kill or a suspend; an end marks first,
  with a table of a bounded size, D2). It counts the live cells of its subtree
  with the cursor, in parts of up to 5 ms. Cursor steps are cheap, so
  that is about 30,000 nodes a part: 3 parts for 65,000 cells, 9 at the
  bound. Nothing opens inside a sealed walk while it counts (D5). It
  then reserves a table with that count as its room, and only then
  marks. A sealed subtree gains no cell, so the count can only be too
  high, never too low.
- **Only the outermost marked walk above a cell owns its table.** Below
  a marked walk, the only walks that may open are a kill inside a
  suspend, and the end walk a suspend opens on a dead node it reached
  (D5). Neither owns a table.
  - The kill takes the cells under it from the suspend's table by key,
    whether they stopped before it opened or after.
  - The end walk finds everything under its node already suspended
    (D2): none of it is in a table.
- **So every cell under a mark has exactly one table, which counted
  it.** An unknown key at the pick goes to the outermost marked walk
  above it. That walk counted the cell, because the cell was live in its
  sealed subtree when no other walk was open there. A known key goes
  back to its own place. Rooms never overlap: two table owners are
  disjoint, and an outer walk counts only after the inner ones ended and
  freed their tables. The puts of a table are at most its room.
- **A lookup probes one table.** The pick's lookup up the tree (at most
  16 parents) meets the outermost marked top, and that walk's table is
  the only one the cell can be in.
- **The cost of waiting sealed.** The cells of an outer walk keep running
  until the walks inside it end and it has counted. Before, the outer
  mark stopped them at once. Those inner walks are themselves bounded
  in parts.

**The table.** Two arrays, reserved together, never grown
(`rhizo_sched::Stopped`):

- `cells`: `Option<Box<Live>>` by *place*, 8 bytes each, filled from
  the front.
- `index`: `(key, place)` pairs, 8 bytes each, open addressing with
  linear probing. The slots number the first power of two at or above
  twice the room, so the load stays at one half or below.

Every operation is a constant:

- **The pick** looks the key up in the tables that cover the cell.
  - An unknown key gets the next place of the outermost walk's own
    table: the pick writes `(key, place)` in the index and the cell at
    that place.
  - A known key whose place is empty gets that same place back.
  - A known key whose place is full is a `debug_assert` (below).
- **A walk** takes a cell by key: it probes the index, then calls
  `take()` on `cells[place]`. Nothing shifts. The index keeps the key,
  so the key always maps to that place.
- **A wake** for a stopped cell finds its entry the same way. It is
  applied there, with the closure the scheduler would have used, so it is
  not lost when the cell is put back.

**A place records no walk (decided by the coordinator).** An earlier
version kept, for each place, the walk that stopped the cell there, so
that a suspend would put back only its own places. That is never needed:
- the only walk that can stop cells in another walk's table is a kill
  inside a suspend (below);
- the suspend ends only after the walks open inside it have ended (D5);
- a kill ends every cell under it, so it takes every cell it stopped
  out of the table before it ends.

So at the suspend's end, every full place of its table holds a cell it
stopped itself, and it puts back every full place. The host's model
checks that each cell put back was stopped by that suspend, and fails
when a suspend may end before a kill inside it.

**A table is found until it is freed.** A suspend clears its mark
before its last parts (D4), so that a cell put back is not stopped
again, but its table still holds cells between those parts. Lookups
for a wake, `take_cell` or a walk's take go on finding the table until
its last part has put back its last cell and freed it. Only the pick
stops looking once the mark is cleared.

**Cells the host borrows (asked by the coordinator).** Some host paths
borrow a live cell and give it back: input, a revoked handle,
`rhizo_take`, a view that ends, new limits from above. They do it with
`with_live`, or with `take_cell` then `requeue`.
- `with_live` acts on the cell in its place.
- `take_cell` looks in the tables first, and takes the cell from its
  place.
- `requeue` needs no case of its own (an earlier version filed the cell
  again there): the cell goes to a run queue, or to wait, as any other,
  and the pick gives the known key its own place back. So does any other
  way a stopped cell might reach a run queue.

So a cell takes one place, however many times it is borrowed. Test:
`input_to_a_stopped_cell_keeps_its_place`, which writes to a stopped
cell's input more times than the table has room for.

**Walks inside walks (asked by the coordinator).**
- A kill inside a suspend takes the cells the suspend stopped by key,
  from the suspend's table, as it would from its own. "Only this walk
  takes it out" now reads: only a walk whose subtree holds the cell
  takes it out.
- The kill also takes the cells under it that the suspend kept
  (`Walk::kept`, D4): their suspend was refused, and they lie in the
  suspend's list, not in its table.
- The suspend's cursor moves past the killed subtree (D5). At its end,
  the places the kill emptied are skipped (above).
- No live cell is promoted out of a table. A kill promotes nothing. The
  only end walk inside a suspend runs on a dead node the suspend has
  reached (D2). Everything under it is already suspended, so none of it
  is in a table, and a cell promoted there is a suspended root whose
  snapshot stays in the reply.

Tests:
- `a_kill_inside_a_suspend_whose_cells_all_stopped`: every cell of the
  killed subtree is stopped by the suspend before the kill opens. The
  kill ends them all, and the suspend's reply lists none of them.
- `overlapping_walks_never_run_a_stopped_cell`: a domain where cells
  keep exiting above 600 children, beside one suspend held open, puts
  more identifiers than twice any table's room. No stopped cell ever
  runs, and every table is freed at the end.

**A model of the bookkeeping (asked by the coordinator).** A scratch
Python model, run before this design was written down, of a random tree
in one domain. Its random events are: open (kill, suspend, or an end on
a cell's exit), seal, wait, count by parts, mark, the pick stopping a
cell, sleep, wake, borrow and give back, fork, exit, the walk's parts,
put back and end. It checks at every step that each put has a place
within its table's room, that no cell under a mark is ever left to run,
that a borrowed cell keeps its place, that a counting or marked walk
keeps its top, and that no stopped cell is left once every walk has
ended.
- **Result:** 300 runs of 4,000 events, no failure. It found two holes
  along the way, both now in D5: two kills of the same cell inside a
  suspend, and a walk inside a walk that did not wait for the walks
  inside it.
- **As a check of the model itself,** the previous rule (count around
  the inner walks, without waiting) fails in all of 200 runs.
- In the model a kill under a walk still counting is refused and tried
  again later, which is what waiting for the mark comes to.
- Task 2.1a made it a host property test in `rhizo-sched`, with
  `proptest` over the same events and the real table. It fails with any
  one of these removed: a known key getting its own place back, the
  wait for the walks inside before the count, keys kept after a take
  (no tombstones), wakes applied in the table, and a suspend waiting for
  the kill inside it before it ends.

**Why not a plain list by place (asked by the coordinator).** No index
and no probing would need the pick to learn a cell's place from its
identifier without the tree's lock. That is ruled out on three counts:

- **The mark visits nothing.** It sets one bit, at once (D1). Giving
  places would make it a visit of the whole subtree in one step:
  `Tree::subtree` takes 11 ms at 65,000 cells, 58 ms at the bound,
  against the 5 ms of a part. Done in parts, the pick could meet a cell
  that has no place yet.
- **A field would cost a hotspot or a cache line.** In `Live`, the
  hotspot, it adds 4 bytes to every live and parked cell. The mark would
  also have to reach each `Live` where it lies, on another CPU's queue,
  which is the lookup again. In the tree's `Node`, it does not fit:
  `Node` is at its 64-byte bound, asserted in `rhizo-cap`.
- **Otherwise it is a lookup from identifier to place,** which is the
  index.

**The index's keys.** Identifiers are given in sequence. A cell can
shape the set in its subtree by making children and ending them, and
so choose identifiers that collide under a fixed hash. The index
therefore mixes each identifier with a 64-bit key drawn per table from
the kernel's ChaCha20 generator and passed in (rule 2): two multiplies
and two xor-shifts. Simulated at half load, 65,000 keys in 131,072
slots, 5 draws of the key each:

| Identifiers | Longest probe, keyed | Mean |
|---|---|---|
| in sequence | 21 to 31 | 1.5 |
| every 64th | 25 to 43 | 1.5 |
| every 4,096th | 23 to 35 | 1.5 |
| chosen to fall in one eighth of the slots under an unkeyed multiply | 27 to 31 (unkeyed: 64,788) | |


**No tombstones.** A take empties `cells[place]` and leaves the index
untouched. A key gets its place once per table, and only its first put
adds to the index. So the index is never removed from, and its probes
never lengthen after the puts.

**Never full at the pick.** Each live cell is in the room of exactly one
table, and has at most one place in it. The pick checks this with a
`debug_assert`. In release, if it ever failed, the cell would run that
slice. It never panics.

**Bytes a cell, for each choice:**

| Choice | Reserved | At the pick |
|---|---|---|
| sleepers' list (before) | 24 bytes an entry, plus hints of 12 bytes a slot at two to four slots a sleeper: up to 72 | allocates: the hints grow with `vec!` in `number_again` |
| a plain list by place (above) | 8 | needs the place: ruled out |
| stopped table | 8 + 16 to 32 = 24 to 40 | allocates nothing |

The room to put cells back (D4) costs nothing more: every live cell has
its place in each run queue since it was made (`queue_room`), and stopped
cells count as live. An earlier version reserved 24 bytes a cell for it.

**Whose memory (asked by the coordinator).** The tables, and the walk's
entry in `Shared::closing`, are reserved as cells take memory: first checked with
`cells_may_take`, or with `memory::set_aside` once #518 is in. They never
take from the kernel's reserve (8 MiB).
- Rooms never overlap (above): each live cell is counted in the room of
  at most one table, whatever the number of walks. So the total is at
  most 40 bytes a cell. A count
  can be high, by the cells that end after it, but never by more than
  the cells it saw.
- The most cells that fit in the kernel's 4 GiB VM, at about 28.5 KiB a
  cell (`density.cell_bytes`), is about 147,000. So all tables together
  come to at most about 6 MiB there.
- Every walk's room is exact, so killing 600 cells in a domain of
  261,120 reserves for 600.

**Small walks take no table (asked by the coordinator).** Before
anything else, a walk runs its cursor over at most one part's worth of
nodes, without acting: 512 for a kill or an end, 64 for a suspend.
- If the cursor reaches the top within that, the walk does it all in
  this turn of the host, unmarked, with no table and no reservation. So
  killing 3 cells among 261,120 touches no table.
- Otherwise it seals, counts, reserves and marks (above). Its first part
  then runs in the turn that marks.
- That peek costs up to 512 cursor steps, about 25 µs.
- A suspend can do the same. A subtree of 64 cells or fewer is suspended
  in one turn, and that is one moment trivially. For a larger one, the
  moment is its mark.

**When the table cannot be reserved:**

- **A suspend** is refused with `ENOMEM` after its count, before its
  mark and before any cell is suspended. Its seal is lifted.
- **A kill, or an end walk** opened because a cell ended by itself, is
  never refused. It goes on unmarked and sealed, with the cursor,
  allocating nothing, and tries the reservation again after every 512
  ends, for what is left of its count.
  - Each end frees at least the cell's own memory, about 28.5 KiB
    (`density.cell_bytes`), against at most 40 bytes a cell for the
    table. So 512 ends free about 14 MiB, enough for the table of the
    largest domain, unless that memory is taken elsewhere meanwhile.
  - At worst the kill or end finishes in that one turn, as it does today.

**The unmarked turn (asked by the coordinator).** The parts above that
run unmarked run in one turn of the host's loop on the boot CPU. That is
not a lock held against the other CPUs:
- They keep running cells, taking the shared lock briefly as usual. A
  cell of the subtree running on another CPU runs until the cursor
  reaches it. Then `Host::take` claims it (`CLAIM` and a wake-up), and
  its CPU gives it back at its next interrupt, within one slice, as for
  today's `kill_tree`.
- Meanwhile such a cell can compute, make system calls on its own state,
  send and receive, and exit or fault.
- It cannot gain a child or a copy, or move. Children and copies are
  made by `children.rs` on its kernel endpoint's requests, moves come
  from the host's requests, and both are served in the host's turns,
  never in this one.
- An exit or a fault on another CPU leaves a finished record, which
  `settle` applies after this turn. A cell the cursor reaches that has
  already finished is ended as finished.
- So in that turn the tree changes only by the walk itself. Cells of the
  subtree may run until reached, up to one slice each, as D3 says of
  marked walks.

**Cells asleep at the mark.** A cell already among the sleepers when
the walk begins is not picked. The walk takes it from there with
`take_cell`, and that pays the same shift. Today's `kill_tree` pays it
too, for every sleeping cell it ends. Task 2.0 makes a removal from the
middle of the sleepers leave a hole that the next compaction drops, as
the tree's gone nodes are. That benefits today's kills too, and is
measured by the same host benchmark.

- **What the holes cost** (decided by the coordinator): 48 B per live
  cell in the sleepers' list instead of 16. Its room counts one hole
  per live sleeper, so the holes never need more than the room already
  taken. Holes at either end are trimmed at once.
- **The compaction is one pass** (`retain`) once holes pass half the
  list, in `number_again`, and before an insert into a full list: one
  pass over the list per half of it removed, 130 to 330 µs at 65,000
  sleepers (host, loaded). A compaction in steps would have to keep the
  holes it passes sorted for the binary searches.

**Every way back to a CPU goes through the pick:**

- wakes, sleepers whose time comes, answers from the network and the
  disk, and the notices of a parked cell all go to a run queue first;
- `Gangs::join` makes the same check before a CPU joins a gang.

**Cells running when the walk begins.** The walk's first part looks at
what each CPU runs: at most `MAX_CPUS` cells, gangs included. Each CPU
running a cell of the subtree is told to leave it (a word per CPU, read
only at an interrupt) and gets a wake-up, as `Host::take` sends today.
The CPU gives the cell back at that interrupt, at the latest at the end
of its slice (10 ms). A gang stops when its last CPU leaves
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
3. put back the cells of the full places of its table (all its own,
   D3), in parts of 512, into the room every live cell has in the
   run queues, then free the table. Nothing is allocated, and the scheduler
   balances them out to the other CPUs as usual.

The order is that one so that a cell put back is not stopped again.
Under an outer mark, a cell put back is stopped again at its next pick,
as it should be (D5).

**A walk given up.** A part may find no memory for its own records (the
list of snapshots, the reply). The walk then ends as above. The
snapshots taken so far stay with the host, and the reply says it was
given up and lists them.

## D5. Walks that meet (decided by the coordinator: no taking over)

**One rule.** A walk seals its top at once (D3). If walks are already
open inside its subtree, it waits, sealed, for all of them to end. Only
then does it count, reserve and mark (D3), and its cursor starts. A
waiting walk takes no turn. (Before the tables, it marked at once and
waited marked. The coordinator's review of the tables showed that an
outer walk cannot count around inner walks and stay within its room.)

**Inside a sealed subtree that is still counting,** nothing opens:

- a kill waits for that walk's mark, then opens as a kill inside it;
- a suspend is refused as busy;
- a cell ending there leaves a dead node and opens no walk.

**Inside a closing subtree,** only two walks may open:

- a kill or an end inside a suspend walk;
- an end walk of a dead node that the suspend itself reaches (D2).

Anything else is refused as busy:

- a suspend inside a kill, an end or a suspend;
- a second kill of a cell already being killed inside a suspend.

A kill inside a kill or an end walk is answered when that walk ends,
with every cell of its subtree ended. A kill is never refused.

**An end over an open walk comes after it.** A cell that ends outside
every walk, with a walk's top or a dead node below it, is refused with
`Closing` (`EAGAIN`) by `Tree::end` (task 1.2): the walk inside goes
first, and the end is asked again once it is done. Only an end under a
walk's top leaves a dead node (D1). This is the end's form of the rule
above (decided by the coordinator).

**A kill at a suspend's own top** is a kill from above, not inside: it
seals, waits for the suspend to end, then counts and marks with a table
of its own. Inside, it would end the suspend's top while the suspend
still walks under it, and its count would have to come from cells the
suspend's table already holds. From above, the suspend ends first with
its usual answer, then the kill finds those cells suspended or put back
and ends them all (as a kill from above does, below).

**How long a kill from above takes to stop its cells.** From its seal,
its cells keep running while the walks open inside it end and while it
counts; then its mark stops them. Once the seal is on, nothing below
can open a walk that it waits for (only a kill, which waits for its
mark), and no cell can be added: only the walks already open at the
seal lengthen the wait.
- **The worst inner walk is a suspend of every cell below.** At 65,000
  cells that is 1,016 suspend parts, about 0.4 s of the boot CPU on CI
  (D6) and twice that in time: about 0.8 s, then about 30 ms of count.
  At the bound of 261,120 cells, four times that.
- **An inner kill of 65,000 cells** is 127 parts, about 165 ms of the
  boot CPU, 0.33 s in time.
- **One 1 GiB cell's suspend** is about 0.3 ms (D6); it is one part.
- So a kill from above stops its cells within about a second at 65,000
  cells, where it used to stop them at once. Cells inside cannot make
  it longer, since the seal refuses everything that would.

**Records, without memory.** A kill or an end is never refused, so
opening one must not need memory:
- **The bits** are in the node (D1).
- **`Shared::closing`** has one entry per walk that owns a table, its
  room reserved with that table: a kill or an end that finds none goes on
  unmarked as without a table (D3). (An earlier version made one entry
  per domain, with the domain.)
- **The walk's own record** (cursor, count, its table) is taken from
  the heap as the cell takes memory, before the seal. A kill or an end
  that cannot have one sets `pending` on its top instead (D1), and
  opens nothing yet. The host keeps one record reserved at boot, and
  when no walk is open in that domain, it uses it in turn for the
  pending tops it finds by a scan of the domain's nodes in parts. So a
  pending kill waits for memory or for the reserved record, never fails.
  `pending` is a seal for what it refuses.

**How many walks, and what the pick pays.** Walks that own a table are
disjoint subtrees. A domain may have any number of them, plus kills
inside suspends, plus walks waiting sealed. The pick finds a cell's
domain in `Shared::closing`, kept sorted by domain with a count of open
walks, by a binary search. Then it pays the lookup up the tree (at most
16 parents) and one probe of one table. So its worst case does not grow
with the number of walks open.

A cell ending inside a closing subtree opens no walk: its node becomes
dead (D1).

**From above, kill or suspend.**

- The outer seal refuses growth at once, and no new walk opens below it
  but a kill, which waits for the outer mark.
- The inner walks end by themselves, each with its usual answer, and
  free their tables.
- The outer walk then counts what is left (cells an inner suspend put
  back included), marks, and finds those cells ended, suspended or
  live. Nothing passes from one walk to another.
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
(the `ktest-node` and `ktest-packages` kernels). Task 1.0 measured a
cell holding 900 MiB written (`ballast`, x86_64, `qemu-microvm` with
`-m 8192M`, of which the kernel uses the 3.0 GiB below 4 GiB): its
suspend takes 254 to 312 µs on GitHub's Xeon 6975P-C, 6973P-C and
8573C runners, and 123 to 140 µs on an EPYC 9V74 (run 51889348435),
well within a part's 5 ms. Task 4.2 measures it again,
and that is the limit we write down.

**The shares of the CPUs** are computed from the whole tree, so they
follow once a walk is over, not after each part, nor when an end only
opens its walk. What waits meanwhile changes nobody's time: the cells a
walk ends do not run, and those it promoted keep their part of the domain
they left, as when memory is short. A change of the tree asked for
meanwhile computes them for everybody, as always. The step that ends
a walk also computes them: its cost grows with the tree, and it may pass
a part's 5 ms. Task 3.2c ends that.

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

- `ps --tree` shows the subtree as closing from its seal on: its cells
  run until the mark, then stop, until the walk reaches them.
- Dead nodes are not listed: their cells have ended.
- A request on a cell inside is refused "closing", except the walks D5
  lets open.

**The audit log.** Two records per walk, none per part:

- at the seal: `kill cell N: closing`, `suspend cell N: closing` or
  `end cell N: closing`. There is no count yet; the walk counts after
  the seal;
- at the end: how many cells were ended, suspended, promoted or refused.

The expiry's `expired` record comes at the end, as today.

## D8. `suspended` and the other host lists

The walk merges no sorted identifiers itself (decided by the
coordinator). #504 joins `held_cpu` and the frames set aside into
`suspended`, and task 1.6 of `count-inherited-memory` gives it a search
that is not linear. This change comes after both and uses that search
for each cell.

## D9. The shares of the CPUs by what changes (task 3.2c)

A cell's share is its part of its domain's time by the weights on the way
from its root (D23 of `add-cell-hierarchy`). Today every change of the tree
computes all of them. They come to be computed by what a change touches, in
five steps, each right alone.

**Shares beside each other, not of a whole (3.2c1).** Nothing in the
scheduler needs the shares of a domain to add up to a fixed number: a queue
goes by the sum of those that are in it. So the root's share is its weight in
a fixed unit, and so is what a child of the root has together with all below
it. Further down, a cell and its children part what the cell's subtree has, as
before. The parts are the same as before; what is new is whom a change
touches:

| What changes | Whose shares change |
|---|---|
| a child of a root comes, goes or weighs more | its own and those below it |
| the same below another parent | those of that parent's subtree |
| a root's weight | its own; its domain's weight |
| a subtree moves | the moved ones, and both parents' as above |
| a cap | none; those below count against it or not |

A process of a cell (`add-cell-processes`) has no weight, and its cell's sum
of children's weights leaves it out. The cell and its processes part the
cell's own share evenly, so one that comes or goes changes the shares of those
alone.

The unit is 2^24. A parent has at most 1,024 children of weight 10,000, so the
sum of a domain stays below 2^48. A virtual time counts 2^48 for each
nanosecond of a share of 1, where it counted 2^32, so that a short run still
counts in the largest domain.

A cell that is not queued changes no queue's order: when it comes, goes or
weighs otherwise, no queued cell is looked at.

**The host tells what changed (3.2c2).** A change of the tree gives the
scheduler the cells whose row of the table above it is, and not the whole
tree. The scheduler keeps by place each cell's parent, weight and the sum of
its children's weights, so that it finds a share with at most 16 steps, and
counts the cells that are not plain roots, so that whether round robin does is
one test. A walk that ends cells tells of each part as it ends it. A change
takes the room for everything it changes before it changes anything: a cell
that moves under one with a CPU cap has room for that cap too.

Some changes still have the scheduler learn the whole tree; 3.2c4 and 3.2c5
take them away.

**The sets by what changes (3.2c5).** A cell that comes to a domain with an
exclusive CPU set, or leaves it, enters or leaves the table of sets alone,
with the room taken before; to leave takes none. When the root that has the
set ends, the set goes with it: its CPUs are shared again, and those left of
its domain wait in the shared queues. Only the host's change of a set looks at
that domain's cells. Nor do sets alone need the shares: they are learnt when a
weight, a cap or a child first needs them, as without sets.

The walk that promotes cells tells each one as it moves it: the top first,
which brings its domain and the room for all that come to it, then those
below. From the end that promotes them until then they are nobody's children
to the scheduler, and stand still. Beside those kept under an ancestor, its
other children get their shares once the last one is in place. Without memory
for a domain the scheduler learns the whole tree at the walk's end, as before.

**Below another parent, on use (3.2c3).** There the shares of a whole subtree
change at once. The parent notes the change's number; a cell whose number is
older finds its share again when it is charged, queued or picked. The number
is one 64-bit counter, read and written under the scheduler's lock with the
links and sums, one change at a time: no share comes from half a change, and
it does not wrap in the life of a machine. The order of a queue is by the
shares its cells were queued with, and the one picked is looked at again
before it runs.

**From round robin to weights (3.2c4).** The table is built beside
the scheduler, its lock not held, while cells go on by turns; the tree cannot
change meanwhile, as every change is the host's. One short step puts it in
place. Those that wait enter it in parts, the lock let go in between; the
scheduler's queues stay the truth, so one that left meanwhile is not found,
and a CPU with none entered yet goes by turns. The way back to round robin,
after a while without need of weights, is in `weigh-with-children` (D2).

**Without memory** a change is refused, as today. An end needs none, but for a
promoted child that comes to be a domain: that one keeps its place in the old
domain and is tried again.

**Checked** against the shares computed from the whole tree after each change
(a property test), by the counts of spawn, end, move and switch, and by tests
that the parts hold while the tree changes at each slice.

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
- **A growing list of stopped cells.** A growing `Vec` would copy up to
  half a MiB under the shared lock, and could fail there.
- **The sleepers' list, with room reserved at the mark.** Taking cells
  from its middle shifts it: 12 µs a take at 65,000 cells (D3). Its
  hints also grow by allocating at the pick.
- **A plain list by place.** It needs either a visit of the subtree at
  the mark or a field per cell (D3).
- **One walk taking over another.** Results would have to pass between
  walks, and a list of kill tops would have no bound. Replaced by the
  wait (D5).
