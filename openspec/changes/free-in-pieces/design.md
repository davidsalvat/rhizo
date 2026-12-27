# Design

## Context

Counted under `-icount`, from #628, #629, `bound-long-calls` and
`count-inherited-memory`. Times are **estimates** at 3 instructions per
nanosecond; none was taken on KVM.

| Work | Unit | x86_64 | AArch64 | At 1 GiB |
|---|---|---|---|---|
| Freeing 4 KiB pages (counted for `munmap`, which does the same and more) | page | 364 | 302 | 26 to 32 ms |
| Freeing a 2 MiB page (for `munmap`) | page | 820 | 670 | 0.1 ms |
| The same, last holder of a page that a copy had split | page | 13,500 | 12,700 | 2.3 ms |
| Bringing in pages from a file's bytes | 4 KiB | 516 | 645 | 45 to 56 ms |
| Freeing a file's blocks | 4 KiB | 168 | 178 | at most 256 MiB: 1.2 to 3.1 ms on KVM |
| `crowded_kill`, a whole small end | cell | 12,506 | | |

How a cell ends today: the CPU that ran it, or the boot CPU for a kill, takes
its tables off the CPU and flushes its translations, walks its page tables
giving back every page, lets its sockets go, and leaves a record. The host
reads the record, tells who waits, and gives the cell's limit back to its
parent.

## D1. The step

One step gives back at most **512 references**: one last-level page table's
worth. A 2 MiB page counts as 64, since the worst one costs 13,500
instructions, as much as 37 small pages.

| Step | Most instructions | Time |
|---|---|---|
| Freeing 512 small pages | 0.19 M | 0.06 ms |
| Freeing 8 split 2 MiB pages | 0.11 M | 0.04 ms |
| Bringing in 2 MiB, as 512 pages or one | 0.33 M | 0.11 ms |
| Freeing 512 blocks of a file | 0.09 M | 0.03 ms |

After each step the CPU looks, with the look of `bound-long-calls` (D1
there): does the host want this cell, or is the slice over?

**Why not steps of 5 ms.** 5 ms is what a *part* of the host's work may take,
and the parts keep it (D3). Between two looks it would be too long for the
other CPUs, which wait for `SHARING` when they copy a shared page: a step
holds that lock, and it is let go between two steps. A smaller step buys
nothing: going back down to the place costs about 2,000 instructions (by
reading), 1 % of a step.

**Where the work stands is in the page tables.** A step that stops clears the
entries it has given back, at each level it passed, and the next one goes to
the first entry left. Only tables the cell alone holds are walked into, as
today, and a cell that ends runs on no CPU, so nobody meets a table half
way. A cell whose tables were parked gives back entries from the end of
its list instead.

## D2. A cell that ends by itself frees itself

The CPU that ends a cell frees **up to 8 steps at once** (4,096 references,
1.5 M instructions, 0.5 ms: the bound between two looks in
`bound-long-calls`). Most cells are then gone, and everything goes on as
today. What is larger becomes an **ending cell**:

- It goes back to the run queue. It is runnable, whatever its threads wait
  for. Its slices do steps and none of its code.
- Its slice ends as any other: when the host claims it or its 10 ms are over.
  An idle CPU takes it as it takes any runnable cell.
- After the pages come the frames of a snapshot it was still restoring from,
  then its files' blocks, in one step: 3.1 ms at most (`bound-long-calls` D5).
- After the last step it ends as today, in today's order: sockets, record,
  parent, whoever waits.

At 1 GiB: about 32 ms on an idle CPU, as long as today, and about 60 ms next
to a cell that computes, whose slices go on.

**Nobody is told early.** Whoever learns that a cell ended finds its memory
and its limit free, as today. If the record went out first, as #628 suggests,
a parent that ends a child and makes the next at its whole budget would be
refused for some milliseconds. For the same reason its sockets close at the
end: a parent may take a closed channel as the news.

**What a peer sees meanwhile.** Its writes go into the room left in the buffer,
then wait (or get `EAGAIN`), and then see the close, as when a cell is busy and
then ends. What was written is dropped with the socket and reaches nobody else.

**To everyone else it has ended.** Suspend, copy, freeze, input, signals and
`WriteFile` find no live cell. A kill answers when it is gone. `ps` shows it
as running, since a state of its own would need a new protocol version. It
is never in a snapshot: it has nothing to go on with.

**No memory is needed to end.** The cell's record is there already, and so is
its place in the queue, which it just left.

## D3. A cell the host ends is freed by the host

`tree-in-parts` ends a subtree in parts of 5 ms, but never splits one cell
(its D6). Now a part that meets a large cell stops after 5 ms inside it, and
the next part goes on with the same cell. The walk's record holds the cell
meanwhile. As there, cells run for at least as long as the part took.

- A kill of one cell is such a walk with one cell in it, and is answered at
  its end. A small cell is ended and answered in the same turn.
- A walk that comes to an *ending* cell takes it from its queue and frees the
  rest itself: also one that suspends, which then treats its node as a dead
  one (D2 there). Marked cells do not run, so it would never end otherwise.
- The same steps free a template's memory and a suspended cell's snapshot
  when the host drops them.

**Why not in its own slices too.** The host kills to get memory back. Next to
100 cells that compute, a 1 GiB cell would need 4 slices, one turn of the
queue each: about 4 s. By parts it takes about 64 ms however many there are.

**A cell ended by another cell** is not one of these. The only way is a signal,
from an ancestor or through a handle with the `signal` right: no request on the
kernel endpoint ends a cell. A signal the target can catch ends it in its own
slice, by itself. `SIGKILL` does not wait for it. Today the host ends the target
when it posts the notice (`post_notice`), all of it at once, and nobody pays. It
will do the first 8 steps, charged to the target (D5), and put the rest back as
an ending cell (D2). The 8 steps are for all the `SIGKILL`s of one turn
together: past them a target starts in its own slices, so that many signals at
once are not one long hold. The operator's own `SIGKILL` is a kill as above.

`Host::kill` stays as it is for in-kernel tests and for cells that never ran:
it runs every step at once.

## D4. Whose frames they are meanwhile

**The ending cell's.** It is in the tree with its limit, and its meter counts
what is not yet given back. Each page returned is one of the rows of the table
in `count-inherited-memory` (D2 there), so each step keeps its invariant, free
frames >= `RESERVE`:

| A page given back | count | pot | `RESERVE` | free |
|---|---|---|---|---|
| that nobody else maps | -1 | 0 | +1 | +1 |
| that another cell maps | -1 | -1 | 0 | 0 |

With the last step the cell leaves as designed there, in one change
(`Meter::end_into`). Two consequences:

- **A family cannot hold more than its limit** by ending cells and making them
  again: the limit comes back when the memory has. The cell also counts as a
  descendant until then.
- **A frame given back by a cell with a limit is not free for others** until
  the end: it is set aside for that cell, and then for its parent, in one
  change. From a cell without a limit it is free at once.

This needs the metered end of task 2.1 there. Without it, frames of an ending
child would be free for anybody for as long as it takes, and then promised to
its parent too. Today that gap is there as well, but short.

**A request that lacks memory while a cell ends:**

| Who asks | What happens |
|---|---|
| A cell within its limit | Never lacks it: what is set aside is there at every step |
| A cell past its limit, or a parent without budget for a child | Refused, as while that child was alive. It has not been told of the end yet |
| The host (`run`, `fork`, `load`...) | Refused, as while the cell was alive. A host that waits for the end first finds the memory |
| A cell without a limit: a page fault, `mmap`, `brk` | Asks again each millisecond, at most 100 ms in all, while any cell that is a root is ending. Then as today |

The last row is new because a fault that finds no memory ends the cell, and
the time in which it can happen grows from 32 to 60 ms or more. A cell cannot
be made to wait longer than 100 ms, whatever others do.

**Why the asker does not free pages itself.** The allocator is often called
with `SHARING` held, which freeing needs too, and a cell would pay for
another's memory.

## D5. What an attacker can do

- **Many large cells ending at once.** They are in the run queues like cells
  that compute, and get the slices of cells that compute: with weights, their
  domain's share. All of them together have at most the VM's memory to free:
  for 4 GiB, about 0.13 s of one CPU in all, however many cells they are.
- **Over and over.** The memory must be taken again first, and taking a page
  costs its cell more than giving it back: 516 to 1,072 instructions from a
  file or by copy-on-write, against 300 to 364. Task 1.1 counts it for
  `mmap` too.
- **Who pays.** The cell: its slices are charged to it and its domain, as
  any other slice of its own. **From the first step:** the first 8, done as it
  ends, count in its last slice, for its domain's weight and its CPU caps.
  Today nobody pays for them, so a domain gains up to 0.5 ms of CPU with each
  child that takes 16 MiB and ends. The same holds for the cells that end
  because their parent did, and for those another cell ends with `SIGKILL`: the
  host frees them, and charges the time to each before it leaves the tree.
  Otherwise the 16 MiB would only move to a grandchild, or the parent would
  signal the child instead of letting it exit. The ended cell's domain pays,
  not the sender's: the memory was its own. A cell
  ended for its CPU quota goes on freeing past it, or it would never end. A
  subtree past its CPU cap waits for the next period, holding its own memory
  only. What the operator kills, the host pays for, as today: no cell can ask
  for it.
- **Growing without a bound.** There is no list. An ending cell is a cell: it
  counts in the bounds of cells, descendants and memory until it is gone.
- **A page read by its next owner.** Two rules, both as today, now for every
  step. *No CPU can reach the pages before the first is freed:* the cell is
  off every CPU and its translations are flushed first (`release_user`). On
  x86_64 its tag keeps old translations, and is not given to another cell
  until the end; the next holder flushes it on each CPU. *A page is cleared
  when it is given out*, not when it is freed: all of it is zeroed or written
  over before a cell can see it. So a page freed half way through an end is
  as safe as any other.
- **Holding `SHARING`.** At most one step at a time, where today it is the
  whole end.

## D6. The first copy of a loaded cell

**Pages first, in parts, with the cell running.** A copy asked for a cell that
still has pages in its snapshot does not start. In each turn the host takes
the cell, brings pages in for at most 5 ms, and puts it back. When none is
left it copies, in one moment, as today.

- **It ends:** the number of pages left only falls, and a part brings in at
  least one. At 1 GiB, 45 to 56 ms of work over about twice that time.
- **Nothing is half done.** To the cell, a page brought in is one it had
  touched. The copy shows the cell as it is at the end of the wait.
- **The cell ends meanwhile:** the request is answered as for a cell that
  ended. No copy was begun, so there is nothing to undo.
- **It is suspended meanwhile:** the same. Its snapshot holds the pages brought
  in and the rest, as after touching them.
- **Memory runs short:** refused as today; the pages brought in stay.
- **A cell that asks for a copy of itself:** its request stays first in its
  inbox and the other askers go on. It pays nothing, as today: it can happen
  once per load, and loads are the host's.
- **Other requests** are answered meanwhile, and a second copy of the same cell
  waits for the same pages.

**The same for the others that need every page:** suspend, freeze, and the
load of a template. In `suspend --tree` the cell is stopped first and the
walk's parts bring its pages in, so the subtree is still of one moment.

**Suspend in the middle of a cut `mmap` or `brk`** (#628). The part to take
away, up to 1 GiB, goes in the same parts, with the cell held by the host, as
it must not go on with the call.

**Sharing what is pending, instead.** The copy would be immediate, but each
copy would later bring in its own page: `n` copies would hold the memory `n`
times, where today they share it. Each would need a mark per page (256 KiB at
1 GiB) and the snapshot kept for all of them. To avoid the second cost, a page
would have to become shared among copies that already run, which is new
machinery on the page fault's path.

## D7. Cost

**A small cell must not pay.** What is added to its path:

| Path | Added |
|---|---|
| End | One subtraction and test for each page table and 2 MiB page given back. Entries are cleared only by a step that stops |
| Fork | Nothing: whether pages are pending is asked today |
| The charge of an end | Nothing for a cell that ends by itself, by reading: `give_back` charges its last slice before freeing, and will do it after. One charge a cell for those that end with their parent, and for those ended by `SIGKILL`, only while cells share by weight. `crowded_end` and `crowded_kill` are kills by the host and charge nothing. Task 1.1 counts it |
| A slice's start | Nothing: an ending cell uses the test a parked cell uses |
| A failed fault or `mmap` | One load, on the way to a refusal |
| Live cells | At most 16 bytes, of about 28.5 KiB |

`fork`, `spawn`, `crowded_kill` and `crowded_end` must be level with main:
their thresholds are 2 %, about 250 instructions for `crowded_kill`. If the
count in the walk costs more than that, only page tables are counted, which a
small cell has two or three of.

**New metrics**, instructions, deterministic:

| Metric | What | Today | Expected |
|---|---|---|---|
| `cell.end_hold_insns` | Longest stretch without a look while a cell with 64 MiB in 4 KiB pages ends | about 5 to 6 M | at most 1.6 M, the first 8 steps |
| `cell.copy_hold_insns` | The same for the first copy of such a cell loaded from bytes, in the parts the host uses | 8.45 M, 10.55 M | at most 0.35 M |

Both would grow with the memory today, and must not after. A part of 5 ms is a
time, so it is measured on KVM: the longest request of the host while a 1 GiB
cell ends, is killed and is copied, with the test of `bound-long-calls` 1.1.

## D8. What this does not cover

Also as long as one cell's memory, found by reading:

- **A move to another domain** copies every page the cell shares: at least the
  cost of bringing them in, so 45 ms or more at 1 GiB. The longest left. It
  needs its own design (#655): half way, the cell would have pages in both
  domains.
- **Suspend itself** moves the frames to the snapshot: about 5 ns a page, 1.3 ms
  at 1 GiB. Under 5 ms up to about 4 GiB, so left whole.
- **Freeze** marks each page. Not counted; task 1.1 does.
- **A published template that was dropped** is looked through for pages still
  shared whenever cells end, until none is.
- **Saving a cell** (#596).

## D9. How others do it

Ideas only; no code was read for this but our own.

- **seL4** makes deletion preemptible. The object being deleted stays as a
  "zombie" that holds how far it got, and whoever next invokes it goes on with
  the deletion. Here the page tables hold how far it got, and the ending cell
  is the zombie.
- **Linux** lets the dying process free its own memory in its own time, in
  batches. That was too slow when others wait for the memory: the process may
  be blocked, or have little CPU. So the `oom_reaper` thread, and later the
  call `process_mrelease`, let another do it. D2 and D3 are that lesson: a
  cell that ends by itself pays, and what the host kills the host frees. A cell
  here cannot be blocked half way through its end.
- **Zircon**: its sources could not be opened for this study, so nothing here
  rests on them.

## Alternatives

- **A list of page tables waiting to be freed**, taken from between slices and
  by idle CPUs (#628). It needs an owner for the frames once the cell has left
  the tree, a rule for who is charged, one for how much of each CPU it may
  take, one for finding a given family's pages, and an answer for the parent
  told too early. The run queue and the tree have all of these already.
- **The record at once and the limit later.** Parents would see refusals they
  do not see today (D2).
- **Only idle CPUs free.** On a busy VM the memory never comes back.
- **A kernel thread that frees.** The kernel has none, and it would be charged
  to nobody.
- **Interrupts taken while freeing.** Every lock on the way would have to stand
  one.
