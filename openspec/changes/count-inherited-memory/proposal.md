# Count what a fork inherits

## Why

Two guarantees about memory do not hold for cells that fork. Both were
measured in the VM (AArch64, 192 MiB, on 0e1bd07) with one hostile cell
that has the spawn right and a limit of 64 MiB. It takes 40 MiB, forks a
4 MiB child of itself and unmaps the 40 MiB, twice.

- **Memory set aside for a cell may not exist.** 95 MiB are then set aside
  and 89 MiB are free. A reserved root of 32 MiB in another domain, with
  almost nothing used, is refused its first 1 MiB and ends. When a cell
  unmaps a page a copy still holds, its count falls and what is set aside
  for it grows, but no frame became free.
- **A subtree holds more than its root's limit.** This one holds 79 MiB. A
  child is not counted for what it inherits, and the parent's count falls
  when it unmaps it.

The cause is one: a page two cells map is counted for one of them, or for
none. Two more gaps come from it or sit beside it:

- **Writes after a fork.** A reserved cell's first write to a shared page
  needs a frame nobody set aside. Beside a cell that took all the memory
  nobody was promised, that write ends the cell.
- **Resume.** A suspended reserved cell was refused its resume beside such
  a neighbour (seen once). From reading the code, its new root table is
  taken from memory nobody was promised.

## What Changes

- A fork of a cell with a memory limit starts with its source's count, so
  every page a cell inherits from another cell counts for each that maps
  it (D1).
- The frames for the copies such cells may still make are set aside at the
  fork, in a pot the family shares (D2).
- The 4 KiB parts of a split 2 MiB page are freed one by one, so a cell
  counts all it holds. A 2 MiB page counts the page table its split needs
  (D2).
- Pages of a root's template are the host's, as those of the page cache are the
  kernel's: a copy with a memory limit counts what it writes of them (D3).
- A cell that asks for a child of itself gives it a limit of at least its
  own count, or is refused (D4).
- Memory is promised and taken in one step (D5), and a resume uses what was
  set aside for the cell (D6).

## Capabilities

### Modified Capabilities

- `isolation`: a fork has its source's memory count; memory set aside is
  free memory.
- `virtual-memory`: the parts of a split 2 MiB page come back one by one.

## Impact

- **Cells that fork themselves** must use less than half their limit: the
  child's limit is carved from theirs and must hold what it inherits. A
  probe in the in-kernel tests found no child given less than twice what it
  inherits. The largest inherits 235 frames with a limit of 2,048.
- **Forks by the host** see no new refusal: a copy has its source's limit
  and is admitted in full today. The one exception is a fork of a cell that
  shares since a fork and whose limit the host then removed.
- **A 2 MiB page counts 513 frames**, 0.2 % more than today. A cell with a
  limit that fits 2 MiB pages to the last frame maps the last of them in
  small pages.
- **The end of the last holder of split 2 MiB pages** frees their frames one
  by one and costs more than today; the other holders' ends cost less (D2).
- **Copies of a template made of a child with a limit** count its pages, as
  forks do.
- **Copies of templates and modules with a limit** count the template's
  pages they write. Today those copies count for nobody. Python and numpy
  modules are not built in the tests above; task 2.2 checks them in CI.
- Cells without a memory limit behave as today.
- Changed: `crates/rhizo-cell/src/quota.rs`, `Frames` in
  `crates/rhizo-mm/src/cow.rs`, `kernel/src/memory.rs`,
  `kernel/src/cell/{frames,fault,publish,tree,children,accel}.rs`,
  `Lazy::finish` in `kernel/src/cell/live.rs` (a hotspot), and `suspend`,
  `resume_bound`, the path to `unsuspend`, `child_of`, `freeze` and
  `spawn_from_template` in `kernel/src/cell/snapshot.rs`.
- No snapshot format, control protocol or dependency change.

## Not in this change

- **The subtree's bound for file data.** A fork shares file blocks too, and
  the file system cannot tell a block inherited from a template, which
  nobody paid for, from one inherited from a cell. This change keeps shared
  file data from being promised twice (D7), but a subtree can still hold
  more file data than its limit.
- **A figure for what the host still holds** of templates and file-only
  modules that ended while copies live (D3): at most what they held.
