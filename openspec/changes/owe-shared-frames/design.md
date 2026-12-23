# Design

## D1. The part is limit less count less owed

A `Meter` gets a third number, `owed`, with `owed <= limit - used` always.
The cell's own part is `limit - used - owed`.

Two sums are global:

- `RESERVE`, as today: the sum of `limit - used`. Cells without a limit and
  the kernel's caches may not take the last `RESERVE` frames.
- `OWED`, new: the sum of `owed`. What is really promised is
  `RESERVE - OWED`, the sum of the parts.

**Invariant:** free frames >= `RESERVE - OWED`. No step below raises the
promised sum by more than it raises the free frames, or lowers the free
frames by more than the promised sum, except the two marked (*), which are
checked against the free frames under the allocator's lock.

The kernel's reserve (8 MiB, or an eighth of memory) stays on top of that.
It absorbs what no meter counts, as today: kernel heap growth, and the
frames a CPU has counted but not yet taken.

| Step | count | owed | part | free |
|---|---|---|---|---|
| Takes a frame of its part | +1 | 0 | -1 | -1 |
| Gives back a frame nobody else holds | -1 | 0 | +1 | +1 |
| Gives back a frame another holds | -1 | +1 | 0 | 0 |
| Copy on write, frame nobody was promised | 0 | 0 | 0 | -1 (*) |
| Copy on write, frame of its part (D3) | 0 | +1 | -1 | -1 |
| The last other holder frees the page | 0 | 0 | 0 | +1 |
| Unmaps a page of the page cache, still cached | 0 | 0 | 0 | 0 |
| Gives back one frame, and n become free | -1 | -(n-1), not below 0 | up to +n | +n |
| Adopts a frame of its snapshot (D5) | +1 | -1 | 0 | 0 |
| Is paid g frames (D4) | 0 | -g | +g (*) | 0 |
| Limit raised by d | 0 | +d | 0 | 0 |
| Limit lowered by d | 0 | falls first | never up | 0 |
| Ends | gone | gone | gone | 0 or more |

The row with n is the last reference to a 2 MiB page split by copy-on-write,
which frees 512 frames. In general, a release takes `c` off the count and
says how many frames `f` became free; `owed` becomes `max(0, owed + c - f)`.

A count that is already 0 (a copy unmapping what it inherited) stays 0, and
`owed` is cut to `limit - used`.

## D2. Every way to give memory back

`Frames::release` says today whether the reference was counted. It will
also say how many frames became free. Found by reading the callers:

| Way | Path | What happens |
|---|---|---|
| `munmap`, `brk`, `MAP_FIXED`, `PROT_NONE` | `space::unmap`, `Metered::free` | release rule |
| Tables a fork shares, on the way to a change | `private_table`, `Metered` | the copy takes a counted frame; the shared table is released, so owed |
| Replacing a page on a write | `CopyFrames` | not counted; D3 |
| Joining 4 KiB pages into 2 MiB | `free_many` through `CopyFrames` | not counted; frees frames, owes nothing |
| A page of the page cache | `release` says not counted | count unchanged; if it frees the frame, a debt shrinks by it |
| File data, names, sockets, pipes | `Meter::credit` | always owed (below) |
| Suspend: a snapshot that refers to frames | `Snapshot::capture`, then the tables freed | D5 |
| Tracked saves | the snapshot adds a reference, the cell gives nothing back | its later `munmap` finds the page shared: owed |
| Templates | the meter goes at `freeze` | nothing stays promised; copies are admitted in full |
| Copies in another domain | `unshare_live` | D5 |
| Parking | only cells without a limit | nothing to do |
| KV pages of a suspended cell | counted when mapped, shared with the kernel's index | release rule: owed while the index or a snapshot holds them |
| Live views | the volume's owner is charged bytes | as file data |
| End of a cell | `space::destroy`, the meter dropped | D6 |

There is no `execve`: a program starts in a cell of its own.

**File data.** A fork shares its parent's file blocks. A parent that
deletes its file is credited for blocks the copy still holds: the same
error, found by reading, with its own test (task 1.3). The file system does
not know which blocks became free, and the heap gives frames back later, if
at all. So `credit` always owes, and the debt is paid from frames that
really are free (D4).

## D3. Copies on write

A copy never changes the count: it replaces one page held by another. When
no frame outside the promises is left, the copy takes one from the cell's
own part, and so do the page tables copied on the way. Only the cell's own
part serves it, so it never takes what was set aside for a sibling or for
another domain. When the part is empty the cell claims (D4), and if nothing
can be paid the write is refused as today.

This is the cold path #388 adds for pages of the page cache, opened to
every page. The first attempt is unchanged. A copy of a page of the page
cache stays counted.

So the question whether a page was counted when it was copied does not
arise when it is later unmapped or shared: the count is the same in both
cases, and what became of the frame is asked of the frame.

## D4. Paying back

`claim` pays a meter `g` frames, taking them off `owed` and `OWED`:

    g = min(owed, free - kernel's reserve - (RESERVE - OWED)), at least 0

**It never promises frames that are not free.** Afterwards the promised sum
is `RESERVE - OWED + g`, at most `free - kernel's reserve`. The allocator's
lock is held from reading `free` to lowering `OWED`, so no allocation and
no other claim comes between. What other CPUs do to the two sums meanwhile
is covered by the order in which they are written, below.

It is tried at cold points only:

- when a cell with a debt asks for more than its part: a page, a page
  table, bytes, or the room `mmap` asks about;
- at a fork, for the cell and its copy;
- when a limit is set: a new cell, `set_quota`, and a parent whose child
  ended.

**No walk over cells.** A copy that ends may leave a parent waiting to be
paid. Nothing needs to be done then. `RESERVE` includes the debt, so cells
without a limit and caches are kept off the frames that came back from the
moment they are free, and the parent claims them when it needs them. If two
cells owe, the first to ask is paid first.

**The debt returns to 0.** Once a cell's copies have ended, and as much
memory is free beyond the promises and the kernel's reserve as it owes, its
next claim pays all of it (`g = owed`). So a parent that forks, works,
unmaps and forks again keeps its whole guarantee as long as the machine has
the memory. Debt remains only while frames are really missing.

**Cost.** One comparison where a cell with a limit takes frames. A claim is
one lock and a few additions.

**Order.** `RESERVE - OWED` is read from two counters. It may be read too
high for a moment, never too low: a step that raises both raises `RESERVE`
first, one that lowers both lowers `OWED` first, and `claim` reads `OWED`
first, with acquire and release ordering. A frame becomes free before the
part that promises it grows. A frame is taken after the part shrank: a
claim on another CPU between the two may count that frame as free, as an
allocation may today; the kernel's reserve covers it, one allocation per
CPU at most.

**Budgets.** A child's limit is carved from its parent's. The child's limit
is set first, all owed, then the parent's is lowered, and then the child
claims. A parent with a debt therefore cannot hand its child a part it does
not have.

**What a cell can learn.** Refusals of a cell with a debt depend on memory
nobody was promised, as those of a cell without a limit do now. Refusals of
a cell that owes nothing still depend only on its own use.

## D5. Suspend, resume and copies

- **Suspend.** The pages stay with the snapshot; the page tables become
  free. The kernel's record of what is set aside for a suspended cell
  (`held_aside`) holds both the limit's rest and what is owed. For a cell
  with a limit the tables are released through its meter, so both come out
  of the release rule.
- **Resume.** The new meter starts with the record's numbers. The root
  table is taken from the cell's own part. A frame the snapshot gives back
  is adopted: it was never free, so the count rises and the debt falls. A
  frame still shared is not counted, as today, and stays owed.
- **Load from a file.** Nothing is owed: the pages take new frames of a
  limit admitted in full.
- **`Lazy::finish`** lifts the limit while it restores the rest, which
  drops the cell's part and promises it again unchecked. It will restore
  past the limit without touching the limit.
- **`unshare_live`** builds the private copy with a second meter that holds
  the cell's part meanwhile. That meter gets the real part, not the
  formula, and claims once the old pages are freed.

## D6. The end of a cell, and admission

A meter that goes takes its rest off `RESERVE` and its debt off `OWED`.
Frames that become free are credited to nobody, so no debt is paid twice. A
frame a copy still holds stays the copy's and is promised to no one.

`admits_copies` and `admits_root` compare with `RESERVE`, which includes
debts, so they refuse earlier than they would need to and never admit a
limit that is not free.

## D7. What was considered

- **Count a copy when memory ran out.** The parent pays twice for one page,
  and the kernel must remember per page which copies were counted.
- **Count a page until its frame is free.** Whoever drops the last
  reference would have to find whose count to lower: an owner per frame, on
  the free path. It bears on the subtree's bound, so the next change weighs
  it.
- **Pay debts when a cell ends.** It needs a walk over all cells, and the
  meters of cells running on other CPUs.
