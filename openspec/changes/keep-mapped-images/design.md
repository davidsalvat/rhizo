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
short or a fifth executable is loaded.

## D2. The place of a fifth executable

The oldest that D1 lets go gives its place. If D1 keeps all four, the
oldest goes, as before.

## Known limits

In these cases cells go on mapping an executable that is no longer kept, as
could always happen before. One of them that changes domain copies it whole
(860 KiB for `peers`), or is refused if there is no memory for that:

- all four places are held by executables D1 keeps, and a fifth comes;
- a spawn finds no frames even for its own tables and takes the kept copy
  itself (`copy_image`); refusing the spawn would be worse;
- D1 lets an executable go that cells map less of than its end frees, such
  as `agent`, almost all of which is writable.
