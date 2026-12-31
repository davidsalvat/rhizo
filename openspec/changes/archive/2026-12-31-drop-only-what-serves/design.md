# Design

## D1. The limit answers first

What a memory limit leaves its cell is set aside for it (`add-cell-hierarchy`,
D4). So a request within the limit is served from that, and one past it can be
refused without asking the allocator. `mmap`, `brk`, a page fault and a growing
stack look at the limit alone, for a cell that has one.

`MAP_FIXED` replaces pages of the cell's own, which make room as the new ones
come: it is refused at the start only past the whole limit. The old pages are
in place then.

## D2. As much as is missing

A request that memory refuses is told how many frames it lacks
(`memory::missing*`), what cells may not take being left out. `give_way` counts
what a drop would free: published pages no cell maps, then programs whose end
frees at least what cells map of them (`keep-mapped-images`, D3). If all of it
is less than what is missing, nothing goes. Otherwise pages go first, each
filled again by one copy, then programs, the least recently used first, until
there is enough.

It counts and drops under one hold of both locks, so two CPUs never count on
the same frames. Another CPU may take what was freed: the request looks again,
and what it then lacks is asked for anew, until it is served or nothing gives
way.

## D3. A refusal is remembered while it holds

Counting walks the tables of every program kept, so a request refused again and
again must not count each time. What a drop would have freed is kept with the
number of references dropped so far. Each reference dropped since adds a frame
at most, and a program that cells map cannot come free before half of what they
map beyond its own was let go. While neither can make up what is missing, the
answer stands. It is forgotten when something is loaded. So it never refuses
what would fit now.

The count is one hold of two locks, that of the kept programs and within it that
of the page cache, so that no two CPUs count on the same frames. A CPU that
starts a program, or maps or faults in a file page, waits for it. It walks every
page the cache keeps while none is free: about 0.87 million instructions for
27,760 pages, measured, and about 2 million for the 65,536 there can be,
reckoned. A refusal that is remembered takes fewer than 400.

## D4. What a host asks for

A host's request (a cell spawned, resumed or placed, a volume attached) may
drop what it lacks, by D2.

## D5. The kernel's part of a cell's request

For a cell with a limit, what the kernel needs beside that limit comes from
its reserve, down to a quarter, or is refused; it drops nothing. This is so for
the room of the queues and of the shares that a child or a move takes, and for
the tables and records of a child or a copy. They are set aside for as long as
the request runs. The answer is `ENOMEM`, and nothing is changed by it.

Two things are left as they were: a cell that loses a view may have its tables
made from what is kept, since it did not ask and must not end for it; and some
requests of the kernel beside a cell's limit still can drop what serves them.

A cell with nothing left of its limit gets the lasting room of such a request
from free memory or not at all, never from the reserve.

**A page within the limit** was set aside for its cell, so what is free and what
is promised fall together as it is taken, and the reserve stays as it is. Only
what the kernel takes for itself makes it smaller. So such a page drops nothing
while a quarter of the reserve is left. Below that, what is kept loaded goes to
make the quarter whole again, and the cell gets its page in any case, down to
the last frame that is not promised to another.

**A parked cell's page tables** (`park-idle-cells`) are asked for whole. Where a
limit has set them aside, they are taken from that, down to the last frame that
is not promised to another, and nothing is dropped. For a cell without a limit
D2 holds: what is kept goes only if it makes up for all the tables lack.
Refused, what is kept stays, however often the cell tries.

A later try of a cell that waits looks through what is kept in vain once a
second at most, whichever cells try (`wait-for-parked-tables`, D2).

**The reserve fills again** when a cell gives back what the kernel took for it,
when the heap returns idle pages (D6), and when the host or a cell without a
limit asks for memory: that needs all of the reserve, and drops for it. Where
only cells with limits run, nothing else fills it. It then stays where it is,
and drops begin at a quarter, each for what is missing of it.

**No program goes and comes back page after page.** Loading one takes frames
that cells may take, so all of the reserve must be there. From then on the
kernel must take three quarters of it before a page within a limit drops
anything.

## D6. The heap's idle pages are free memory

The kernel's heap keeps pages whose blocks are all free. Whoever finds no frame
asks for them first (`heap::trimmed_for`), before anything kept loaded goes,
the reserve is used or the request is refused. A request that is served pays
nothing for it. `Heap::trim_small` bounds how often a refused one makes the
heap look: not before it grew by an eighth, or an eighth of its live
allocations and at least 16 went. A cell refused in a loop has it look once.

This is so for a heap below 1 MiB. A larger one is trimmed as cells end, once
half its allocations went or its pages doubled (`trim_if_due`); until then a
refusal leaves what it keeps idle.

## D7. Lists as long as what cells hold

A list whose size grows with what cells hold is asked for whole before it is
filled, and the request is refused without room for it. The kernel makes one
such list: the pages that copies into another domain share, of the published
templates and the executables kept loaded. A copy that maps public pages only
needs none.

The pages are counted first, then the list is asked for, by D5 if a cell with a
limit asks and by D4 if not, and then it is filled. A cell that is promoted as
its parent ends did not ask and would end without the list: for it the rest of
the reserve may go too, after what is kept loaded. If another CPU loads a
program in between, it is counted again. A template that is let go of and still
waits for its last copy needs only the pages of the executables: without room
for those it waits until another cell ends.

What a cell counts for its queues is its own, as a page is (D5). So the check
beside it is the same quarter of the reserve, where it was half.

**In every test** the runner looks whether the kernel stayed within its reserve.
In the test build only, the heap compares what is free with what is set aside
for cells each time it grows, and a test that saw less free fails. What a test
takes by hand of the reserve and of cells' frames is the test's, not the
kernel's, and does not count until it is given back.

## D8. The cell's own part counts once

Of what an operation sets aside, the cell's own part counts once. What a limit
leaves is set aside for its cell already. An operation that takes its memory
from that holds it, so that no other CPU sees it free, and marks it in the same
word of the reserve, as queues are: it is held, and promised only by the limit.
Each frame the heap takes then lowers by one both what is free and what is
promised.

The mark ends where the count is settled:

- A change of files counts what it adds first, and the count and the mark
  change in one step (`Meter::charge_own`). The rest of what it holds goes back
  as it ends.
- A suspended cell's end gives back what it held in one step with its hold
  (`memory::settle_aside`). The tables made for the capture go before, since
  they hold the files too.
- A resumed cell counts its files before it gets its limit. The mark ends right
  after the snapshot's copy of them went (`memory::own_is_back`). In between is
  only the freeing.

The mark is kept in the CPU's own record of what it holds, so it is put by and
comes back with it (`beside`, `set_aside_within`). Cells without a limit look at
all that is set aside, marked or not, and are refused what they were before.
