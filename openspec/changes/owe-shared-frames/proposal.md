# Never promise memory a copy still holds

## Why

A cell with a memory limit has the part it does not use set aside, so it
gets that memory whatever its neighbours do. The part is computed as limit
less count. When such a cell unmaps a page that a copy of it still holds,
its count falls and the part grows, but no frame became free. The kernel
then promises more memory than there is, and the reserved cell that asks
next is refused, or ended at a page fault.

A hostile cell can do this alone. Measured in the VM (AArch64, 192 MiB, on
0e1bd07): a cell limited to 64 MiB with the spawn right takes 40 MiB,
forks a 4 MiB child of itself and unmaps the 40 MiB, twice. 95 MiB are then
set aside and 89 MiB are free. A reserved root of 32 MiB in another domain,
with almost nothing used, is refused its first 1 MiB and ends. The same
happens when the host makes the fork and a cell without a limit holds the
rest of memory; without the unmap, the other root gets all of its 32 MiB.

Two gaps have the same cause, a part that is a formula instead of an
account:

- **Copies on write.** After a fork, a reserved cell's first write to a
  shared page needs a frame nobody set aside. Beside a neighbour that took
  all the memory nobody was promised, the cell is ended by that write, with
  most of its limit unused.
- **Resume.** A suspended reserved cell was refused its resume beside such
  a neighbour (seen once). From reading the code, its new root table is
  taken from memory nobody was promised, not from its own part.

## What Changes

- Each meter keeps, beside its count and limit, the frames it **owes**:
  frames of its share that are not free for it. Its own part is limit less
  count less owed (D1).
- A page given back that another holder keeps is owed (D2). A copy on
  write takes a frame of the cell's own part when no other is left, and is
  owed (D3).
- What is owed is paid back from memory that is free and nobody was
  promised. Cells without a limit and the kernel's caches are kept off the
  frames that come back until then (D4).
- Suspend and resume carry the part and what is owed (D5).

## Capabilities

### Modified Capabilities

- `isolation`: memory set aside for a cell is memory that is free.

## Impact

- Changed: `crates/rhizo-cell/src/quota.rs`, `Frames` in
  `crates/rhizo-mm/src/cow.rs`, `kernel/src/memory.rs`,
  `kernel/src/cell/{frames,fault,publish,tree}.rs`,
  `Lazy::finish` in `kernel/src/cell/live.rs` (a hotspot), and `suspend`,
  `resume_bound`, the path to `unsuspend` and `child_of` in
  `kernel/src/cell/snapshot.rs`.
- No snapshot format, control protocol or dependency change: what is owed
  is the kernel's, never in a file.
- Cells without a memory limit owe nothing and never claim.

## Not in this change

- **A subtree can still hold more than its root's limit.** In the run above
  the subtree of 64 MiB holds 79 MiB: a child is not counted for what it
  inherited, and the parent's count falls when it unmaps it. After this
  change that no longer takes memory set aside for others, but it still
  takes memory nobody was promised. `cell-hierarchy` says a subtree never
  holds more than its root got, so that bound does not hold yet. Who pays
  for an inherited page changes what a fork costs; the next change settles
  it.
- **A cell at its limit has no part left.** Beside a neighbour that took
  the rest of memory, its first write to a shared page still ends it.
