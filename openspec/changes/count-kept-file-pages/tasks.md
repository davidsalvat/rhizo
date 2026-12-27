# Tasks

- [x] 1. Figures before any code, on both architectures: a second start of
  CPython, of numpy and of Node.js on private files, time and memory, with the
  pages found and with copies; a program that maps the same private file
  twice; a hundred starts of one program. Verify: the figures are in the design
  (D4).
- [x] 2. A gated count of a start that finds its pages (D6): the change
  `count-dynamic-start`. Verify: it is in main, with its baseline key
  (`workload.dynamic_run_insns`: 971,459 on x86_64, 534,880 on AArch64, #760).
- [ ] 3. The page cache keeps published pages only (D1, D2). Verify: host tests
  of `rhizo-abi`: a private page is the caller's own in every mapping, before
  and after the file changes, and a published one is found by all; and in-kernel
  tests that fail before, on both architectures:
  - the cell of issue #731, with nothing set for the test, takes no more than
    its limit and 1 MiB, and a cell without a limit still gets its memory;
  - limited children started from one private program take no more than their
    limits;
  - a cell without a limit that maps private files, limited later, counts them.
  In main (#773) with its tests. Left: a test of the last case, a cell limited
  after it mapped private files.
- [ ] 4. No gated count is worse; `workload.dynamic_run_insns`,
  `cell.cow_fault_insns`, `cell.child_spawn_insns` and the counts of forks are
  level. Verify with the instruction counts of CI.
