# Design

## D1. What stays kept under pressure

The kernel counts the frames of the kept copy, each once however many
cells map it: those a cell maps too (shared), and those that dropping the
copy would free (its own pages and its tables). It keeps the executable
while the first are more than the second. File pages already follow the
simpler rule, a page a cell maps stays (`Pages::trim`); an executable goes
or stays whole, so it needs the comparison.

"Any page mapped" would let a cell unmap all of its executable but one page
and pin the rest for as long as it lives. With the comparison, what an
executable pins is less than what cells map of it, whatever its size, and
at most four are kept. The pages a cell does not map, its `.bss` and
writable data included, count as what the drop frees. (The size of the
static CPython was not measured; the bound does not depend on it.)

**Who pays.** Kept frames are taken with `alloc_for_cell`, which leaves the
kernel's reserve and what is set aside for reserved domains. So what stays
kept is never taken from a reserved domain. It can be missed by cells
without a memory limit and by the admission of a new root.

**Cost.** One pass over the kept copy's page table, only when memory runs
short (D3) or a fifth executable is loaded.

## D2. The place of a fifth executable

The oldest that D1 lets go gives its place. If D1 keeps all four, the
oldest goes, as before.

## D3. A failed allocation does not walk the tables each time

What stays kept would be walked again by every allocation that fails, with
the images' lock held and interrupts masked, and a cell can make
allocations fail in a loop. One look at four mapped executables of 2,000
pages of 4 KiB each takes 396,000 instructions (x86_64, `-icount`; 120,000
with 200 pages each), which is of the order of 0.1 ms.

A page a cell lets go of leaves the shared side and joins the own side, so
an executable with `n` more shared frames than own ones cannot fail D1
before `n / 2` references to shared frames were dropped. The kernel counts
those drops, of any frame, and does not look again before the count reaches
the smallest `n / 2` of the executables it kept, or an executable is added.
A failed allocation then takes 337 instructions here. The count errs only
on the side of looking too early, so no executable that D1 lets go is
missed when memory is refused.

A cell that is alone in mapping an executable can still bring it to the
edge of D1 and then force one look per page it lets go of there. Each look
runs in that cell's own CPU time, but holds the lock.

## Known limits

In these cases cells go on mapping an executable that is no longer kept, as
could always happen before. One of them that changes domain copies it whole
(860 KiB for `peers`), or is refused if there is no memory for that:

- all four places are held by executables D1 keeps, and a fifth comes;
- a spawn finds no frames even for its own tables and takes the kept copy
  itself (`copy_image`); refusing the spawn would be worse;
- D1 lets an executable go that cells map less of than its end frees, such
  as `agent`, almost all of which is writable.
