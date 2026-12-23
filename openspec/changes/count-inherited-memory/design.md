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
| Gives back a page nobody else maps | -1 | 0 | +1 | +1 |
| Gives back a page another cell maps | -1 | -1 | 0 | 0 |
| Writes a shared page: copy | 0 | -1 | -1 | -1 |
| Writes a template's or cached page: copy | +1 | 0 | -1 | -1 |
| Gives back a template's or cached page | 0 | 0 | 0 | 0 or more |
| Forked by the host, copy of limit L, count U | child: U | +U | +L | 0 (checked, D5) |
| Forks a child of limit L from its own | child: U | +U | 0 | 0 |
| Ends; s of its pages are mapped by others, f are freed | gone | -s | -(limit - count) - s | +f |

One frame per family member, the root table, is never shared; the fork
steps above count it in `U` and take it from the child's limit.

The pot is exact: it holds `n - 1` for each page. A member draws on it only
for a page it shares, once: by copying it or by giving it back. So no
member can use up what another needs, and nobody competes for frames that
come back. There is no debt, claim or order between cells.

**When the pot is empty** though another holder keeps the page, the count
stays as it is when the page is given back, and a copy is counted as a new
frame. That is safe for both guarantees, and costs the cell part of its
limit until it ends. It takes a holder nobody counts:

| Holder | What happens |
|---|---|
| Suspended cell, its snapshot | still a member: its count, limit and pot stay in the kernel's record (D6) |
| Save, tracked or not | exports a suspended cell's snapshot: no holder of its own |
| Template, page cache | their pages count for nobody (D3) |
| Published modules | templates: the same, in every domain |
| Cell without a limit that shares with one that has one | the member's part of the pot is made when it gets its limit: `+U` if it shares pages, and admission asks for it. Pages it later finds shared beyond the pot stay counted |
| KV index | a block found in the index is mapped once more by a suspended cell and counted: the index keeps a pot of its own for these, `+1` per frame found |
| A 2 MiB page split by copy-on-write | below |
| File blocks | D7 |

The last member's end empties the pot.

**Split 2 MiB pages.** A write to a shared 2 MiB page splits it, and the
whole page stays until its last 4 KiB piece is given back. A cell could
keep one piece of each, count one frame and hold 512. So a cell with a
limit does not split a page that is counted: `CopyFrames` refuses the
split, and the page is copied whole, the fallback `Frames::split` has
today. The pot has the 512 frames. A template's page is still split:
nobody counts it, and the pieces written are counted. Cost: the first write
of a fork with a limit to a 2 MiB page copies 2 MiB and not 4 KiB. Copies
of templates and cells without a limit keep the split.

If no 2 MiB run is free, the copy is 512 small pages and one page table,
which is counted and refused at the limit.

**Page tables** a fork shares are counted and copied like pages. A copy of
one made for an unmap also goes through the pot; today it needs one frame
of the limit for a moment, which a cell at its limit does not have.

## D3. A template's pages are the host's

At `freeze`, the pages and tables the template alone holds get the mark
the page cache's frames have (`Refs::kept`), until they are freed. Giving
one back credits nobody, and a copy of one is counted (`CopyFrames`, as
#367 does for cached pages). A copy of the template starts with count 1.

So a limit bounds what a copy writes, and a module copy does not pay for
the module: a 32 MiB child of a larger module is not refused.

A cell frozen while a fork of it lives shares pages that count for the
fork. They are not marked, and the template remembers how many they are,
usually none: its copies count them, as a fork's would.

Cost: one bit per page at `freeze`, a cold operation, and for a cell with
or without a limit one addition per copied page, which #367 already does
for cached pages. `cell.cow_fault` copies a template's page, so it is the
count to watch (task 4.1).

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
- **Resume.** The new meter takes over the record. The root table comes
  from the cell's own limit. Every page mapped again counts, shared or not:
  today a shared one does not.
- **`Lazy::finish`** lifts the limit while it restores the rest, which
  drops what is set aside and promises it again unchecked. It will restore
  past the limit without touching the limit.
- **`unshare_live`** (a move into another domain) makes private copies with
  the pot's frames and the cell's own limit, and leaves the pot.

## D7. File data

A fork shares its source's file blocks. A source that deletes a file is
credited for blocks the copy still holds, the same double promise (found
by reading; task 3.1 tests it).

- The bytes counted for the source are counted for the child, and go into
  the pot, in whole frames.
- The file system says, with the change of what it holds, how many bytes of
  that another holder keeps (`Arc::strong_count` of the block) and how many
  a write copied. Those go through the pot. When it is empty nothing more
  is set aside.
- Bytes no copy can hold (thread records, queued signals, channel rooms,
  lockfiles) and blocks nobody shares are credited as today, at once. A
  cell that never forks sees no difference.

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
- **Counting a template's pages in every copy.** A module child would need
  a limit above the module's size.

The rules of D1 to D4 for pages were run as a model, 3,000 random histories
of 400 steps with 191,553 forks by the host and by cells, templates, ends,
and in most runs a neighbour that takes everything nobody was promised. The
pot was always exact, the subtree within its limit, `RESERVE` never above
free memory, and no take or write within a limit was refused. Page tables,
2 MiB pages, suspends and file data were not in the model; task 1.1 is.
