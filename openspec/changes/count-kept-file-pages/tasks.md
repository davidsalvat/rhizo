# Tasks

- [x] 1. Figures before any code, on both architectures: a second start of
  CPython, of numpy and of Node.js in one domain on private files, time and
  memory, with the pages found and with copies; a program that maps the same
  private file twice; one that executes itself 100 times. Verify: the figures
  are in the design (D4), for a decision before task 3 (taken: they are accepted).
- [ ] 2. The count `cell.dynamic_start_insns` (D6), on its own. Verify: it is
  the same in two runs on both architectures, is gated by `bench/baseline.json`
  and is described in `bench/README.md`.
- [ ] 3. The loader is told the domain a child's program is loaded for (D2),
  on its own. Verify in-kernel, failing before: limited children started from
  one private program take no more than their limits, and children without a
  limit share its pages.
- [ ] 4. A limited cell neither fills nor finds the private pages kept (D1).
  Verify: a host test of the page source, and in-kernel tests that fail
  before: the cell of issue #731 with the shipped bound takes no more than its
  limit and 1 MiB, a neighbour without a limit keeps its memory, a limited
  child under a root without a limit does no better, and neither does a child
  asked for without naming a limit under a limited parent. Public pages are
  found still, and the `workload.*` counts do not change.
- [ ] 5. Copies for a cell that maps kept pages when it gets its limit (D2).
  Verify in-kernel, for a limit set by the host, a copy made as a child of a
  cell without a limit, and a move: the pages count at once, read the same, and
  the old frames come back; without memory it is refused and nothing changed.
  With 65,536 pages, no hold passes 5 ms, measured for the count and for a
  part. Between two parts: the cell is ended, suspended, copied and moved. A
  parent on published files, and copies of a template that maps private ones,
  copy nothing; `cell.child_spawn_insns` and the fork counts stay level.
- [ ] 6. The cache asks for memory as the cell that fills it (D3). Verify
  in-kernel, with the rule of `finite-default-limits` on: a cell without a limit
  that maps changing files leaves what the rule says.
- [ ] 7. No gated count is worse, and task 1's figures are taken again. Verify
  with the instruction counts of CI.
