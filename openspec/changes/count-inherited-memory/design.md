# Design

## D1. Every cell counts what it maps

For cells with a memory limit, a page or page table mapped by `n` of them
counts in each of the `n` meters. A fork's child starts with its source's
count (its own root table in place of the source's), not with 1.

Two kinds of page count for nobody: those of the page cache, as today, and
those of templates (D3). Below, "page" means any other.

The bound of `cell-hierarchy` follows: every page a subtree holds is
counted by at least one cell that maps it, no count passes its limit, and
the limits in a subtree add up to at most its root's.

## D2. The pot

A page counted `n` times is one frame, so `n - 1` frames are counted and
not taken. They are what the `n` cells need to make their own copies. Each
family of forks keeps them in a **pot**, an atomic counter its meters
point to. `RESERVE` becomes the sum of `limit - count` over meters, as
today, plus the pots.

**Invariant:** free frames >= `RESERVE`. Each step changes both alike:

| Step | count | pot | `RESERVE` | free |
|---|---|---|---|---|
| Takes a frame | +1 | 0 | -1 | -1 |
| Maps a 2 MiB page (below) | +513 | +1 | -512 | -512 |
| Splits a shared one: the table | 0 | -1 | -1 | -1 |
| Gives back a page nobody else maps | -1 | 0 | +1 | +1 |
| Gives back a page another cell maps | -1 | -1 | 0 | 0 |
| Writes a shared page: copy | 0 | -1 | -1 | -1 |
| Writes a template's or cached page: copy | +1 | 0 | -1 | -1 |
| Gives back a template's or cached page | 0 | 0 | 0 | 0 or more |
| Forked by the host, copy of limit L, count U | child: U | +U | +L | 0 (checked, D5) |
| Forks a child of limit L from its own | child: U | +U | 0 | 0 |
| Ends; f of its pages are freed, s are mapped by others | gone | -s | -(limit - count) - s | +f |
| Ends, a child: its limit goes back to its parent | gone | -s | +f | +f |
| A root's pages become the host's (freeze, D3), `w` of them 2 MiB pages mapped whole | gone | -w | -(limit - count) - w | 0 |
| Any other cell is frozen (D3) | stays | 0 | 0 | 0 |
| A limit changes from L to M | 0 | 0 | rest(M) - rest(L) | 0 (checked if it rises) |

`rest(L)` is `limit - count`, and 0 for a cell past its limit or without
one. A copy of a cell past its limit is admitted for `U`.

One frame per family member, the root table, is never shared; the fork
steps above count it in `U` and take it from the child's limit.

The pot is exact: it holds `n - 1` for each page, and one table for each
2 MiB page a cell maps whole. A member draws on it only
for a page it shares, once: by copying it or by giving it back. So no
member can use up what another needs, and nobody competes for frames that
come back. There is no debt, claim or order between cells.

**Only members hold a counted page.** All of this rests on that rule, so
that `s` is known when a member ends: it is its pages' count less the
frames that came back. No count is ever left over from an empty pot, and an
end takes from the pot what that member put there. A pot that would fall
below what D6 allows is a bug of the kernel, asserted in test builds. Every
holder follows the rule:

| Holder | How |
|---|---|
| Suspended cell, its snapshot | a member: its limit, count and pot stay in the kernel's record (D6) |
| Save of a suspended cell | no holder: it writes out that cell's snapshot |
| Template, published modules | their pages are the host's, or the template is a member (D3) |
| Snapshot of a template that is a member | takes copies of the pages; it already asks for room for them |
| Page cache | its pages count for nobody |
| Cell without a limit | no member; pages it shares are the host's before it or another holder counts them (below) |
| Member whose limit is removed | stays a member (below) |
| KV index | drops its reference with the last cell's, under its lock, so it never holds a page alone. A block it finds counts for one cell more: `+1` to `RESERVE`, `-1` when a cell that is not the last gives it back. A resumed cell gives its KV back once its sessions have read it |
| File blocks | a pot of their own (D7) |

**A cell's first limit.** Cells without a limit share pages nobody counts.
When one gets a limit, a walk marks each page and table it shares as the
host's (D3), and counts the rest, as for a cell that never forked. What a
shared table leads to is shared too, whatever its own count of references
says. The cell starts no family and nothing goes into a pot: its first copy
after that does so, as any other. The host decides this, and as today what
the cell had from a fork does not count for it. The walk comes before a
root is admitted, so what is asked for is what the limit leaves beside what
the cell alone holds. A cell that never shared pages is not walked, nor is a
copy of a template whose pages are the host's, so a module's start does not
pay for this.

What asks for the walk is a mark of its own, not the one that asks for the
lock of shared tables: a cell whose tables are all its own takes no such lock,
and may share pages all the same. The first count clears it.
A resumed cell has the mark always, without a look at any page.

A first limit where the cell is, is held against what it then counts: the pages
it has, those still to come back, the page tables of both and its kernel
memory; for a suspended cell what its snapshot alone holds.

The count goes on beside other cells: no CPU runs the counted one, so what it
alone holds stays its own, and what its copies do meanwhile only takes their
references away. The walk does not skip what is below a table marked as the
host's: a cell that has such a table alone again writes in it as it is, and
its new pages there are its own. Walking beside the template a cell was
copied from, and skipping the tables both have at the same address, would
hold; it is not built.

A parked cell is not unparked for this: its list has the same pages, sizes
and references. The tables its unpark builds follow from the addresses in the
list. They are free meanwhile, so whenever a parked cell has a limit they are
left out of its count and set aside, as a suspended cell's are, and the
unpark takes them from there.

A suspended cell has no tables to walk. The control kernel, which holds its
snapshot, has the host read it just before the limit: the frames it alone
holds are counted, and the page tables its resume takes are set aside, also
past the limit. A caller that does not show the snapshot has the whole limit
set aside: more than needed, never less. The suspend itself counts nothing
for this (counted there, it cost 1.3 % of `cell.suspend_insns` and 12 % of
`volume.suspend_copies_insns`). The resume marks what the snapshot still
shares.

*Cost.* 98 instructions for each 4 KiB page (x86_64, `-icount`): 202,734 for
8 MiB, so about 3.2 million for 128 MiB. The same 8 MiB with 2 MiB pages takes
28,686, and each more 2 MiB page about 150, so about 40,000 for 128 MiB. The
walk is still one stretch of one CPU (4.3 looks at larger cells). At one instruction a cycle and
3 GHz that is about 1 ms for 128 MiB in 4 KiB pages, and 5 ms for 600 MiB: an
estimate, not measured on a real machine. It happens once in the life of a
cell, and only to one that was forked without a limit before.

**A limit changed, removed, set again.** A family is left only by ending or
by private copies (D6), never by a change of limit. A member whose limit is
removed keeps counting and drawing on the pot; it only has nothing set
aside. Set again, its count is right, and only `rest(M)` is asked for: no
`U` is added, however often. A copy of a member without a limit is a member
too, and the host's fork of it asks for `U`. That is the one fork by the
host that can newly be refused.

**2 MiB pages come back in pieces.** Today a page that a write split stays
whole until its last 4 KiB piece is given back. A cell could keep one piece
of each, count one frame and hold 512. From this change on:

- All whole mappings of a page together are one reference to each of its
  512 frames. How many they are is one number per 2 MiB block
  (`Refs::split`, there today). A piece mapped on its own is one more
  reference to its frame. `extra` counts both, four bytes a frame.
- A frame is freed when its count goes, whoever else has other pieces. The
  allocator's bitmap already takes back single frames of a block.
- `Frames::split` turns the caller's whole mapping into 512 references. The
  last whole mapping has nothing to change: its references become the
  caller's.
- The end of the last whole mapping walks the 512 counts. Each page's walk is
  one hold of the lock of the counts, and the frames nobody else has are
  freed after it, those next to each other together.
- The end of a page table gives back its pages in the same way: those next to
  each other in memory are counted down in one hold of the lock and freed
  together (`Frames::free_run`).
- Whether a whole page is shared no longer shows in its first frame alone.
  So `share`, `try_share` and `is_shared` take the page's size.

The table of steps then holds for pieces as for any 4 KiB page. `SPLIT`,
`is_shared_beyond` and `free_many` go.

**A 2 MiB page counts 513 frames**, from when it is mapped until it is
given back: its own and the page table a split needs. That frame goes into
the pot, also for a cell that never forked. A split takes it from there and
leaves the count as it is. So a cell at its limit can always split, with or
without a free 2 MiB block. Mapping 2 MiB in small pages costs 513 today,
so what fits in a limit in small pages still fits. It also ends a
difference there is today: 2 MiB taken as a whole count 512, so a cell exactly
at its limit gets them only while a whole block is free. Neither a fork nor its
source has anything to add, so a source at its limit is forked as today.
Promotion takes the copy's 513 from the cell's limit and gives back the
pieces and the table. A cell whose limit does not leave that keeps its
pieces.

A template's whole page counts for nobody. Its split counts a table and
the piece written, from the copy's own limit.

**Measured** with a throwaway kernel, instructions under `-icount`, AArch64
and x86_64, writing one byte in each of the 25 large pages of a 50 MiB cell:

| | copy's memory | writes | copy ends first | copy ends last |
|---|---|---|---|---|
| Split as today | 212 / 228 KiB | 111k / 100k | 824k / 759k | 848k / 780k |
| Copied whole | 50.0 MiB | 8,224k / 6,596k | 16k / 24k | 28k / 30k |
| Pieces, two-byte counts, each frame freed apart | 212 / 228 KiB | 146k / 126k | 485k / 529k | 1,468k / 1,480k |
| Pieces as built (task 1.4) | 212 / 228 KiB | 133k / 107k | 211k / 228k | 318k / 337k |

Freed apart, the frames cost the last holder about 50 instructions each,
1.7 to 1.9 times today's end. Task 1.4 frees them in runs, and counts down
eight neighbours at a time where they have the same count, as they nearly
always do. It moves work from one end to the other, so both ends together,
for the same 25 pages:

| | today | as built |
|---|---|---|
| Copy first, then its source | 856k / 793k | 468k / 514k |
| Source first, then the copy | 856k / 793k | 365k / 394k |

A write that splits a page pays for the walk of the counts: 900 and 300
instructions more than today.

**Counts of four bytes.** Two bytes hold 65,536 references to a frame, which
is `CELLS_MAX`, and a cell's page tables hold a frame once: just enough, but
`SPLIT` took one of the values, and at 65,536 references `share` panicked the
kernel. Four bytes cost 0.05 % of memory more. The build fails if `CELLS_MAX`
ever comes near what a count holds, so no split can pass its count and none
is refused for it.

**Page tables** a fork shares are counted and copied like pages. A copy of
one made for an unmap also goes through the pot; today it needs one frame
of the limit for a moment, which a cell at its limit does not have.

## D3. A template's pages are the host's

**What can be frozen.** Any cell the host runs, a child included. Only the
host's requests make templates: `freeze` and the load of a template. What a
cell asks for (a child, a module) only copies templates that exist, so no
cell can bring this about.

**A root that shares no counted page**, the usual case. Its pages and
tables get the mark the page cache's frames have (`Refs::kept`), until they
are freed; each frame of a 2 MiB page gets it, so its pieces keep it after a
split. Its count goes, `limit - count` and the tables its 2 MiB pages had in
the pot are no longer set aside, and no frame is freed: `RESERVE` falls and
there is nothing to admit. Giving one of
these pages back credits nobody, and a copy of one is counted
(`CopyFrames`, as #367 does for cached pages). A copy of the template
starts with count 1.

A copy of a 2 MiB page counts its 512 frames, and the limit is asked for all of
them first. Without room for them the page is split and the cell copies the
4 KiB parts it writes, until it is at its limit. The eight parts of a group
(`cow-groups`) are counted once they are mapped, so the limit is asked for a
whole group before each. The tables on the way to a copy count too.

**After such a template ended** what its copies share with it is still the
host's. They count what they counted before, in one domain or in several.
The memory comes back when the last of them ends. Pages come back sooner where
they wrote or unmapped all of them, and files where they wrote all of them; a
published template's stay until the last one ends, and so do the files of one
that has had a copy in another domain (`keep-template-files`).
It is at most what the template held. Forks of a copy are copies here, and a
copy kept when its parent ends, too. The file data copies share with a
template, and that of a file-only module that was unloaded, stays in the same
way: a cell that mounts one counts the names. A module's blocks are the
host's until the last cell that mounts them ends, and `stats` does not show
them yet.

Only what the operator loaded or froze can be held so, and no cell can add to
it; a cell that ends may end a template placed below it. A cell that lives on
can keep it held; the operator ends that by ending the cell.

**A template without a limit** is marked once, at its first copy that has
one, not at `freeze`: most templates never have such a copy, and the copies
without a limit would pay for the marks (measured with every template marked:
`workload.warm_insns` +5.7 %, `cell.cow_fault_insns` +2.0 %). That copy pays
for the walk, 40,012 instructions for a template of 50 MiB in 2 MiB pages and
43,777 for one of 100 MiB (x86_64, `-icount`); each later one pays for a look
at the mark of the template's root (22 instructions).

Copies without a limit may run already then. Nothing they map changes. What
they copy of the template from then on counts for them, as a copy of a cached
page does, and still counts as copied (`Meter::copied`), so the rule that has
them leave memory free (`finite-default-limits`) holds as before.

A copy that gets its first limit from the host after it was made is not of
this case: the walk at a cell's first limit (D2) marks what it shares.

**Any other cell**: a child with a limit, or a cell with a living fork that
counts its pages. The template stays a member of its family (`freeze` starts
one if the cell had none), as a suspended cell does: it keeps its count, its limit, what is set aside and its place in
the pot. `RESERVE` does not change. Its copies count its pages, as forks do.
Only a root's limit goes, with what it left set aside: nobody gets it back,
and the template never runs again.

This is what keeps a child's limit exact. The tree gives it back to the
parent when the template is dropped, not when the cell is frozen, and copies
may still hold the frames then. As a member the template ends like any
child: the parent gets the limit, the pot loses `s`, and `RESERVE` rises by
the frames freed. If the pages were the host's, the parent's part would rise
by the count with no frame freed.

The tables of a template are the host's too. A copy pays for a table of its
own when it changes what is below it, an unmap included: at its limit it is
refused with `ENOMEM`. A suspended copy gets all its tables anew, so to
resume it may need up to one frame for each table that was the host's, which
a copy at its limit does not have. So what is set aside for a cell with a
limit, suspended or resumed, is never less than the frames its pages still
to come take anew (`Meter::held`), its tables among them, also past the
limit. The suspend makes those tables, or is refused and the cell runs on;
the resume takes them again. The cell then counts more than its limit and
takes nothing more, as after a limit lowered below what it holds.

So a limit bounds what a copy of a root's template writes, and a module
copy does not pay for the module: a 32 MiB child of a larger module is not
refused.

Cost: a walk and one bit per page, once per template, and for a copy of a
marked one one addition per copied page, which #367 already does for cached
pages. `cell.cow_fault` copies a template's page, so
it is the count to watch (task 4.1).

## D4. A cell that asks for a copy of itself

`spawn` from a cell's own memory with a limit below its count is refused
with `ENOMEM`, before anything is made. It cannot start and then be ended
for that. The tree already refuses a limit the parent cannot give.

The child's limit comes straight from the parent's: `limit - count` of the
parent falls by L, the child gets `L - U` and the pot `U`, in one change of
`RESERVE` by 0. No other CPU sees those frames as free in between. The
child's root table comes from its own limit. When a child ends, its limit
goes back to its parent the same way.

## D5. Promise and frame in one step

`RESERVE` changes under the frame allocator's lock, in the same section as
the frames it answers for:

- a cell with a limit takes frames if there are at least `RESERVE` free,
  and `RESERVE` falls as they go;
- a frame given back raises `RESERVE` as it becomes free;
- admission of a root or of a host's copies checks and sets aside at once.

Today the two are apart: a frame counted and not yet taken can go to
another cell, as can one freed and not yet set aside again. For a 2 MiB
page that is 512 frames per CPU, the kernel's whole reserve on four CPUs.
With one step there is nothing under way to bound.

**Measured** with a throwaway kernel, one frame taken and given back by a
cell with a limit. Instructions under `-icount`, AArch64 and x86_64: 194.8
and 190.6 today, 184.1 and 174.7 with one step. Time on x86_64 with KVM (AMD
EPYC 7763, a runner of 4 CPUs, no steal, both variants taking turns in one
kernel, 6 runs of 1,500 rounds each):

| ns, lowest and highest of 6 runs | today, median and p90 | one step, median and p90 |
|---|---|---|
| 1 CPU | 12.7; 12.8 to 12.9 | 12.3; 12.4 to 12.5 |
| 4 CPUs at once | 1,384 to 1,392; 1,409 to 1,412 | 1,122 to 1,147; 1,158 to 1,178 |

That is one CPU model and one case: `RESERVE` and the allocator are global, so
cells of one domain and of several take the same path.

It is built in two parts. Task 1.3 does the first two points, for every
frame a cell takes, gives back or copies. Task 1.6 does the third: the host
keeps what it admitted aside until the meters that count it do, in one change
with them, or until the root, copy or volume is refused for another reason.

Changes that move no frame (a page given back that another cell maps, D4)
leave `RESERVE` as it is and need no lock.

A meter is only touched by the CPU that runs its cell, or under the cell
lock when its threads run on several (`gang.rs`: system calls and faults
that change tables hold it). The pot is atomic, as members run on different
CPUs.

## D6. Suspend, resume and private copies

- **Suspend.** The kernel's record of a suspended cell (`held_aside`) keeps
  its limit's rest, its count and its pot. Its page tables become free, and
  are given back through the meter first, so the record says what is really
  left.
- **Two holders at once.** A suspended member's snapshot gives its frames
  back without `SHARING`. If it does so while another cell copies a page
  only the two hold, the copy was for nothing. What the drop of the
  reference returns decides, under the lock of the counts. The copy takes
  its frame from the pot; the snapshot's drop, not the last, takes one more;
  the cell's own drop is the last and frees the old frame, which goes back
  to the pot. The end is exact. In between the pot is one page too low.
  Copies in families hold `SHARING`, so there is one at a time: at most one
  page, 2 MiB, which the kernel's own reserve of 8 MiB covers for cells
  with a limit. For that, a resumed member counts as sharing; today it does
  not take `SHARING`.
- **Resume.** The new meter takes over the record. The root table comes
  from the cell's own limit. Every page mapped again counts, shared or not:
  today a shared one does not.
- **Pages still in the snapshot** count from the resume on (change
  `count-restored-cells`): `Lazy::finish` no longer lifts the limit while it
  restores the rest. Those whose frames the snapshot holds are there
  already, so they are left out of what the limit sets aside
  (`Meter::expect`): the cell takes each over with its count, and nothing
  more is set aside or free by it. One that the cell unmaps before it is back
  is let go of at once (`Snapshot::give_up`), as its room is the cell's again.
- **A shared page goes from the snapshot to the cell** with the snapshot's
  reference and count, copy-on-write. One more reference would count it twice
  until the last page is back.
- **`unshare_live`** (a move into another domain) makes private copies with
  its own limit and with frames set aside for it, and leaves the pot.

**A move that copies checks that it all fits first, and is charged to who
asked.** A subtree that goes to another domain takes private copies of what
it shares, public objects excepted, in two passes:

1. The first copies nothing. It adds up what each cell's copies take, page
   tables included and a 2 MiB page as D2 counts it. The cell's limit has to
   hold them, but for the tables of its 2 MiB pages: a copy takes these only
   where no 2 MiB are free together, and a cell that filled its limit with such
   pages could never leave its domain otherwise. They are set aside with the
   rest, before anything is copied. If a copy does take them, the cell counts
   them past its limit: at most one frame for each 2 MiB page. It gets nothing
   more until it is below its limit, nor may it move again: its pages are 4 KiB
   pages then, whose tables the limit has to hold. What a limit leaves is set
   aside for its cell already; the rest is set aside at once, or the move is
   refused. A cell with a limit gives its old pages back as it copies, and what
   they counted stays set aside for the next, less what this one counts past
   its limit: for all of them it takes the largest of their copies, not the
   sum. So does a template that is a member of its family. A template whose
   pages are the host's (D3) and a cell without a limit give back nothing that
   is known beforehand: those are added up. The larger of the two figures is
   set aside. Then the scheduler is asked for the room the move needs, and what
   it gives is let go again: taking a cell out for its copy may use it.
2. The second takes each cell out, those with a limit first, looks again at
   what it needs, and copies out of what is set aside. What the copies did not
   take goes back at the end, whatever comes of the move. The scheduler is
   asked again, now for the move itself.

A template of the host's that shared with cells of the subtree alone finds
itself alone at its turn and copies nothing. When memory has room for the
largest copy but not for the templates' too, the move therefore goes on, and a
template that does share with others then refuses it.

A move that shares nothing makes the first pass only, which is the look it
took before.

A refusal after a copy stays possible in four cases: a template without room,
as above; a cell of the subtree that ran between the passes and grew past its
limit or past what is free; the scheduler's room, gone since it was first asked
for; and, where the host places a cell, the tree itself. Only the host puts a
template whose pages are its own into a subtree, and each try is charged to who
asks. What was copied by then stays, and is right: each cell counts its own
copies and shares them with nobody. So the same request made again pays for the
rest only. A request that memory refuses leaves the executables kept loaded as
they are (`drop-only-what-serves`). One dropped in between because that served
another request is the one case left: its pages, public until then, are now
shared by the cells alone, and a cell that maps them copies once more. After
that it shares nothing, and further tries copy nothing. The first pass needs
the tables of a parked cell, and refuses the move if memory cannot hold them;
that is by reading, for no run reached it: other checks refuse such moves too.

The time of both passes is CPU time of the cell that asked for the move, or
that gets the child, also when it is refused: it counts against its limit and
its share as if it had run. Nobody pays for what the host asks. A first count
(D2) comes with a limit the host gives, so nobody pays for it either.

A child made of a template of another domain that is not published goes the
same way: checked, charged, then copied. It is copied at once, not page by page
at its first writes as a fork is, because until then both domains would map the
same frames, and the time a read or a write takes would tell each of the other.
Only what the host publishes may be shared so (D21 of `add-cell-hierarchy`);
a page two page tables share is marked copy-on-write in both.

A copy of a published template that has not run maps public pages only, so its
two passes copy page tables alone and look no page up. Every module a cell adds
is such a copy. One function answers it, `Host::maps_public_only`, and test
builds compare it with the look at every page each time. The pages a published
template maps are public by definition, and the copy maps the same ones, made
in the same request with nothing else of the host in between. What could make
one of them private, or another page:

| What | Why it does not |
|---|---|
| The template writes | it never runs, and the host writes no memory of a template |
| The copy writes | it has not run: the question is asked before it is filed with the scheduler |
| The copy is wiped (`MADV_WIPEONFORK`) | it can: zeroed frames take the place of the template's. A copy with a wipe range is looked at page by page |
| The template gets tables or pages of its own (published as a member of a family, or moved) | those it maps now are the public ones: the list is always read from its tables |
| A page of a file is replaced | the file has another frame then; the template goes on mapping the old one, which stays public with it |
| The kernel drops programs or file pages it keeps, short of memory | only its own reference goes; what the template maps is public as the template's |
| The template is withdrawn | the answer is no from then on, and its copies are private in full |
| The template is dropped | no copy of it is made any more |

## D7. File data

A fork shares its source's file blocks. A source that deletes a file is
credited for blocks the copy still holds, the same double promise (found
by reading; task 3.1 tests it).

- The blocks counted for the source are counted for the child, and go into
  a second pot, in whole frames, made at the first fork that shares some. It
  is an object of its own: a cell that leaves the family of its pages (a move
  into another domain copies them) still shares its file blocks.
- It is not exact: a block from a template looks like one from a cell. So it
  never goes below zero. An error there can refuse a file write, never a
  write to memory. What is left in it goes with its last member.
- The file system says how many blocks a change gave up that another holder
  keeps, and whether a write left the block it copied to one. The drop
  decides, not a look before it: of two cells that let go of a block at once
  on two CPUs, `Arc::into_inner` gives it to exactly one, with no lock.
- What was given up is credited as far as the pot has it, which loses as
  much. A copy takes its frame out of the pot first, and puts it back if the
  writer turns out to be the last holder. While one is being made, the pot
  says so: a cell that finds it short looks again until the copy is made,
  instead of being refused for a frame about to come back. That is the time
  to copy one block. With an empty pot and no copy being made, the copy
  counts as a new block.
- A cell that ends or is suspended (its snapshot has file data of its own)
  leaves: the pot loses the blocks others hold, counted as they are dropped.
  That is one look for a copy that never changed its files, else one at each
  block of the files it changed. A cell that becomes a root's template keeps
  its blocks, so it can only look: what a copy gives up meanwhile on another
  CPU may be taken twice, one frame a block, and a later file write of the
  family counts a new block instead.
- A child that runs a program of its parent's files counts the file data its
  parent counts, as a fork does, and shares the pot, though not its pages:
  so `spawn` may refuse it with `ENOMEM`. The room comes out of the limit the
  parent lends it, looked at before the program is loaded. What the parent
  counts beside file data (names, tables, queues) is known and left out, so
  that a parent that wrote little asks for little. A program file the parent
  wrote itself counts as file data and again as the pages the child maps.
- Bytes no copy can hold (thread records, queued signals, channel rooms,
  lockfiles) and blocks nobody shares are credited as today, at once. A
  cell that never forks sees no difference.
- A limited cell that never forked, made from a template, copies its blocks
  uncounted as before (known gaps of `bound-file-copies`).

What stays open is in the proposal: blocks inherited from a template and
from a cell look alike.

## D8. What was considered

- **Owed frames beside the count** (the first version of this change). The
  count stays that of today, and each meter keeps the frames it owes for
  pages given back and still held. It keeps the promise, but an owing cell
  is paid from whatever comes back, first to ask: a hostile cell can take
  what an honest one waits for. It does not bound a subtree either.
- **Owed frames count against the limit.** A parent that writes all its
  pages after a fork needs twice its memory.
- **A child pays once it is a page's only holder.** It needs an owner per
  frame, and a child could be refused for what its parent did.
- **One count per family, held at the root.** Cheap, but at the bound what
  is refused is a copy on write, which ends a cell that did nothing wrong.
- **One global pot.** Exact as long as every holder is counted. A template
  dropped or a limit changed while pages are shared leaves a surplus for
  ever; with a pot per family it goes with the family.
- **Counts kept from an empty pot** (the second version of this change). A
  holder nobody counts left pages counted with no frame in the pot. At that
  cell's end they cannot be told from pages others share, and they would be
  taken from what a later fork put there.
- **Copying a family's 2 MiB pages whole.** Exact with today's counts, but a
  fork that writes one byte in each page of 50 MiB takes 50 MiB (above).
- **The table counted when a page becomes shared.** A fork shares page
  tables in constant time. It does not know how many large pages are below
  them, nor does a cell learn that the other holder of one ended.
- **Counting a template's pages in every copy.** A module child would need
  a limit above the module's size.

The rules of D1 to D4 and D6 for pages were run as a model, 3,000 random histories
of up to 500 steps with 420,972 forks: templates of roots and of children, cells
without a limit, limits set, removed and set again, suspended members, a
member's end in the middle of another's copy, and in most runs a neighbour
that takes everything nobody was promised. The pot was exact after every
step but in the middle of a copy, the subtree within its limit, `RESERVE`
never above free memory, and no take or write within a limit was refused.
Four rules taken out one at a time each broke it: the frame given back to
the pot after a copy for nothing, children's templates as members, the
first limit's marks, and members staying when their limit is removed. The
KV index and file data were not in the model.

2 MiB pages and page tables have a model of their own, with the counts of
D2 as the kernel will hold them and 8 pieces a page: 3,000 histories of 300
steps, 119,074 forks and 4,004 splits, with templates, suspended members,
children, promotion and a neighbour that takes everything nobody was
promised. After every step the counts, the free frames, the pots and
`RESERVE` matched the mappings, and no write failed for lack of a frame.
775 splits were made by cells exactly at their limit, 11 of them with no
whole block free. It does not have limits that change, cells without a
limit or a snapshot dropped in the middle of a copy.
