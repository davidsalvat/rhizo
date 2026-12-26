# Design

Figures are of x86_64 in QEMU, with throwaway tests. Those marked *sum* are
added from measured parts, not measured as such.

## Context

| Program, its files private to the domain | Pages kept | Counted for the cell |
|---|---|---|
| "hello", linked dynamically | 581 (2.3 MiB) | 61 |
| Debian's `python3` | 2,480 (9.7 MiB) | 1,292 |
| CPython with numpy | 12,330 (48 MiB) | 20,103 |
| Node.js | 27,654 (108 MiB) | 13,783 |

With the same files published by the host, a domain keeps none of them.

## D1. A limited cell maps its own copies

The cache already gives a cell its own copy when the domain's part is full, and
a cell outside any domain never finds or fills a private page. A cell with a
memory limit is treated as the latter: the page source is asked with no
domain, so the lookup among private pages is not even made. A child of a
limited cell always has a limit, carved from its parent's, so "has a limit of
its own" is the whole test, one comparison in its meter.

It goes by cell and not by root: a child with a limit under a root without one
would otherwise pass its limit in the same way.

It must not find pages either, not only not fill them: a page another cell of
the domain kept would stay, counted for nobody, for as long as the limited one
maps it.

Such a page is never marked as kept, not even for a moment: the mark lasts
until the frame is freed and takes it out of every count
(`count-inherited-memory` D2). An unmarked page counts for the cell that maps
it and for its copies like any other, and no row of that table changes.

Rejected:

- *Charge the root while a cell maps the page.* At the last unmap the count
  falls and no frame comes back, as the page stays kept, so what limits set
  aside would no longer be there; and a child with room of its own would be
  refused because its root is full.
- *A part P of the root's limit for kept pages.* It works, and its rules are
  known: P comes out of the limit, what is kept is taken from P under the
  allocator's lock, both change in one step. But a fixed share takes memory
  from every small root: an eighth of 8 MiB is lost to its cells always, and
  its 256 pages do not hold "hello". So P would be 0 unless asked for, which
  is this change. It can be added when a workload needs it: many cells of one
  limited root, started apart, on private files.

## D2. Which cells need copies, and when

**`run` needs none.** It loads the program before it sets the limits, but the
program is a static executable of the host's and the file sets it can be given
are published, so a new cell maps no page kept for a domain. What it maps later
it maps with its limit.

**A program a cell starts as its child** is loaded from its parent's files and
gets its place and limit after. So the loader is told for whom it loads: no
domain for a child that will have a limit, as in D1, and nothing is copied
twice; its parent's domain for any other, whose pages its siblings then find.
Today it uses the child's own number as the domain, which is right only for a
root.

**A copy under a cell without a limit** is the case that comes back. A child
always has a limit, its parent maps the domain's kept pages, and a fork shares
them. So each such child takes copies of all of them, at every spawn and not
once: about 1.2 ms for what `python3` maps (2,480 pages), 6 ms for numpy and
14 ms for Node.js, if all of it is private. Under a limited parent there is
nothing to copy, as it never maps a kept page.

**A live cell that gets its first limit**, from the host or by a move, does
the same, once.

**A template takes its copies when it is frozen**, once. They are then the
template's pages like the rest of it, and its copies share them: a copy of a
template stays as cheap as today, whatever files it maps.

A move into another domain needs nothing new: `unshare` covers it.

### Nothing to copy costs one test

Each live cell has a mark, "may map a kept private page". The page source sets
it when it hands out such a page, so never for a public page nor for a copy of
the cell's own. A copy of the cell inherits it, as does a snapshot the kernel
holds in memory; an exported snapshot stands alone and has none, so its format
does not change. Without the mark there is no walk: a parent on published files
pays one test at each spawn. `cell.child_spawn_insns` and the counts of forks
and templates must stay level.

The mark can stay after the last such page is unmapped. The next walk then
finds none and clears it, in the parent as well.

### Counted at once, copied in parts

At 65,536 pages the copies are about 33 ms. A cell can cause them through a
child it asks for, so they are not made in one hold of the kernel:

1. **Count.** With the cell out of the scheduler, a walk over its page tables
   counts the kept private pages. It copies nothing. Its longest time is to be
   measured (task 5); past 1 ms it goes in parts too, as the cell does not run
   meanwhile.
2. **Admit.** That many frames are asked for in one step, as for any memory.
   If they are not there, or if a child asked for does not have them within
   its limit, the limit, placement or spawn is refused, and nothing was
   changed. Otherwise the pages count for the cell from now on, and the frames
   it has yet to take are set aside in `RESERVE`. So the limit holds at once,
   and a copy never fails for lack of memory.
3. **Copy.** The cell is runnable, but the CPU that picks it copies before it
   enters it: up to the next 2 MiB boundary at a time, 512 pages and about
   0.3 ms, then the look of `bound-long-calls` (does the host want the cell, is
   its slice over). It is the cell's CPU time and counts against its cap. No
   thread of it runs until the last page is done.

Each part takes a table shared with another cell for its own first, copies the
pages, changes the entries, and gives the old frames back after the old
translations are gone: a flush on this CPU, and a mark that makes any other CPU
where its threads ran flush before it runs them. No CPU runs the cell
meanwhile, so no shootdown is needed.

**Between two parts** the cell is whole: each entry leads to the old frame or
to its copy, with the same bytes.

- *It is ended, by itself never, by the host or its parent:* its tables are
  freed as always, and what was set aside for the rest is given back.
- *Its limit changes, or it moves inside its domain:* as for any cell, since
  its pages are counted already.
- *It is suspended, copied or frozen:* that waits until the copies are done. A
  cell that asks gets `EAGAIN`, as for a subtree that is closing; a request of
  the host stays in the control kernel's loop and is tried again at each turn.
- *It moves into another domain:* `unshare` copies everything it shares, and
  what was set aside goes back.

The pages a cell holds already may be more than a limit the host sets, as
today: it gets no more.

Rejected:

- *Leave those pages uncounted until unmapped.* Admission would have to count
  them, a copy of the cell would hold them longer, and the spec would need an
  exception with a bound.
- *All in one hold*, with 33 ms as the bound: more than six times the 5 ms that
  `bound-long-calls` allows.
- *A limit or loader argument for `run`:* no page would ever take that path.

## D3. A cell without a limit

- It shares pages with its domain as today, 65,536 at most, one frame each:
  256 MiB. They come only from free memory that no limit has set aside.
- Under the rule of `finite-default-limits`, a cell without a limit must leave
  a part of memory free, measured by what it holds. The cache asks for its
  frames as if by nobody, so that a cell could hold 256 MiB more than the rule
  lets it. It will ask as the cell: holding what the cell holds and what its
  domain keeps. Refused, the page is not kept and the cell's own request
  follows, with the same answer.
- Which pages go first stays as it is. At the bound: pages of the same domain
  that no file holds any more and no cell maps. Short of memory: every kept
  page no cell maps. Never one that is mapped, nor another domain's for the
  bound of this one.

## D4. What it costs

In frames (*sum*), files private, two cells of one limited root started apart:

| | Today, counted | Today, taken | With this change |
|---|---|---|---|
| `python3` | 2,584 | 5,064 (19.8 MiB) | 7,544 (29.5 MiB) |
| CPython with numpy | 40,206 | 52,536 (205 MiB) | 64,866 (253 MiB) |
| Node.js | 27,566 | 55,220 (216 MiB) | 82,874 (324 MiB) |

One cell takes the same memory as today, all of it counted now: Node.js needs a
limit above 162 MiB where 54 did.

Measured on AArch64, what a second start takes at its highest, found and with
copies: "hello" 52 and 228 KiB, `python3` 4.7 and 13.7 MiB, numpy 79 and 120 MiB,
Node.js 55 and 158 MiB.

### Time

Measured with a throwaway kernel on GitHub's runners: x86_64 with KVM, in
milliseconds; AArch64 emulated with `-icount`, in millions of instructions
(kernel crates built with `opt-level = 2`, so not comparable with the gated
counts). Files private, one CPU, each start to its end. "Found" is the second
start in one domain today; "copies" is what a limited cell will do.

| | First start today | Found | Copies | Against found |
|---|---|---|---|---|
| "hello", x86_64 | 0.71 | 0.42-0.48 | 0.79-0.85 | +90 % |
| "hello", AArch64 | 1.94 | 0.88 | 1.69 | +91 % |
| Debian's `python3`, x86_64 | 13.6 | 11.9 | 12.6-12.8 | +7 % |
| Debian's `python3`, AArch64 | 69.1 | 62.1 | 66.0 | +6 % |
| CPython with numpy, x86_64 | 82.1 | 71.1 | 84.6 | +19 % |
| CPython with numpy, AArch64 | 419 | 391 | 418 | +7 % |
| Node.js, x86_64 | 65.0 | 41.3 | 55.7 | +35 % |
| Node.js, AArch64 | 11,729-11,878 | 11,423-11,565 | 11,289-13,480 | within its spread |

Node.js on AArch64 differs more from start to start than by its pages; its load
alone goes from 28.6 to 67.5.

- A program that maps the same 8 MiB private file again: 0.05 us a page today
  and 0.46 us with copies on x86_64, about 1,000 and 2,700 instructions on
  AArch64; and 8 MiB more memory for each mapping, where today it is none.
- A hundred starts of "hello" one after the other: the last costs what the
  second does, found or copied, and no memory stays behind. A cell cannot
  execute itself: the kernel has no `execve`, so a start by the host stands
  for it.

So a cell started alone, or first in its domain, gets faster than today, as it
no longer fills the cache. Slower is a cell with a limit that maps private files
another cell of its domain has mapped:

- a program a cell starts as its child, from private files of its own;
- a copy a cell without a limit makes of itself as its child, at each spawn
  (D2): 1.2, 6 and 14 ms of the child's own time for `python3`, numpy and
  Node.js, before its first instruction;
- copies of an agent that each load a package it installed before they were
  made.

What `rhizo run` starts is not, as its file sets are published; nor is a copy
of a template or a child of a limited cell, which find nothing to copy.

### Before and after `drop-old-file-blocks`

The base this change's cost is measured from, AArch64 with `-icount`: "hello",
its 467 pages found, takes 887,312 instructions to its end, 884,176 before that
change (+0.35 %), of which 55,296 are the load, 54,592 before (+1.3 %);
`python3` 62.1 million in both. A first start, which fills the cache, takes 1.7 %
less than before it.

## D5. Touch points

- `drop-old-file-blocks` is in: a kept page is one frame.
- `count-inherited-memory`: no row changes. A copy counts what it inherits only
  once its task 2.1 is in, so a test of a copy's count waits for it.
- `cow-groups`: reads neither the count nor the charge of a kept frame.
- `finite-default-limits`: D3 above, and its task 3.1, which runs the demo with
  the rule on.

## D6. A gated count for the page cache

No gated metric maps file pages through the cache: the counted CPython is a
static executable, and `workload.dynamic_run_us` is a time, taken on main only.
So `cell.dynamic_start_insns` is added: "hello", linked dynamically, from its
published files, started once so that its pages are kept and then counted from
its start to its end. The benchmark behind `workload.dynamic_run_us` already
does that start; the count is one more reading of it. It goes in before the
code of D1, as a small pull request of its own, so that D1 is measured by it.

Private files and copies get no metric of their own: what they cost is the copy
of a page, which `cell.cow_fault_insns` already gates.
