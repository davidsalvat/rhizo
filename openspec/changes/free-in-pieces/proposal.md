# Proposal

## Why

Two pieces of the kernel's work are as long as one cell's memory, and
neither can be interrupted:

- **The end of a cell** (#628). A cell with 1 GiB in 4 KiB pages takes 80 to
  95 M instructions to free, about 26 to 32 ms (estimate).
- **The first copy of a cell loaded from a file** (#629). Every page still in
  the file's bytes is copied first: 135 to 169 M instructions at 1 GiB, about
  45 to 56 ms (estimate).

Meanwhile that CPU runs nothing else. If it is the boot CPU, or the only one,
the host answers no request. `tree-in-parts` cuts walks over many cells and
`bound-long-calls` cuts system calls; both leave one cell's memory whole.

## What Changes

- **A step.** Memory is freed, or brought in, at most 2 MiB at a time: about
  0.1 ms. After each step the CPU looks whether it is wanted.
- **A large cell that ends frees itself in its own time slices.** It stays in
  the run queue and in the tree, with its limit and its count, and runs no
  code of its own. Its end is told when its memory is back. There is no list,
  no new owner of frames and no new thread.
- **A cell the host kills is freed by the host**, in the parts of
  `tree-in-parts`: 5 ms at most, then cells run for as long.
- **A copy waits for the pages.** The host brings them in by such parts while
  the cell runs, and copies it when none is left. A suspend, a freeze and the
  load of a template do the same.
- **A small cell ends as today**: up to 16 MiB in 4 KiB pages, or 128 MiB in
  2 MiB pages, in one go.

## Impact

- Specs: `scheduling`, `fork`, `control-plane`.
- Code: `rhizo-mm` (`cow`: freeing that stops and goes on), `rhizo-snapshot`
  (giving back a snapshot's frames in steps), `kernel/src/cell` (`sched`,
  `slice`, `park`, `live`, `snapshot`, `children`), the control kernel's
  requests.
- After the code of `tree-in-parts` and `bound-long-calls`, and task 2.1 of
  `count-inherited-memory`.
- No change to the snapshot format or the control protocol.
- Not covered: D8 names what else grows with one cell's memory.
