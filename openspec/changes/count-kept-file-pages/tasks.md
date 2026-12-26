# Tasks

- [x] 1. Figures before any code, on both architectures: a second start of
  CPython, of numpy and of Node.js in one domain on private files, time and
  memory, with the pages found and with copies; a program that maps the same
  private file twice; one that executes itself 100 times. Verify: the figures
  are in the design (D4), for a decision before task 3.
- [ ] 2. The count `cell.dynamic_start_insns` (D6), on its own. Verify: it is
  the same in two runs on both architectures, is gated by `bench/baseline.json`
  and is described in `bench/README.md`.
- [ ] 3. A limited cell neither fills nor finds the private pages kept (D1).
  Verify: a host test of the page source, and in-kernel tests that fail
  before: the cell of issue #731 with the shipped bound takes no more than its
  limit and 1 MiB, a neighbour without a limit keeps its memory, and a limited
  child under a root without a limit does no better. Public pages are found
  still, and the `workload.*` counts do not change.
- [ ] 4. The first limit of a live cell, and the domain a child's program is
  loaded for (D2). Verify in-kernel: twenty limited children started from one
  private program take no more than their limits, and children without a limit
  share its pages; and for each of the three ways a live cell gets a limit, a limit set by the host, a copy placed under a limited cell and
  a move there: the pages are counted, read the same, and the old frames come
  back; without memory for them it is refused and nothing changed. The same
  for a suspended cell and a template.
- [ ] 5. The cache asks for memory as the cell that fills it (D3). Verify
  in-kernel, with the rule of `finite-default-limits` on: a cell without a limit
  that maps changing files leaves what the rule says.
- [ ] 6. No gated count is worse, and task 1's figures are taken again. Verify
  with the instruction counts of CI.
