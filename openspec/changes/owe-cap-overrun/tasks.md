# Tasks

- [ ] 1.1 The record of D1 in `rhizo-sched`. Verify: a property test over
  random slices, CPUs, budgets and changes of the cap: over every stretch of
  time the use is within `cap * T + B` plus the slices in progress.
- [ ] 1.2 The record moves on resume, on a load in place, and to the children
  kept at the capped cell's end (D3). Verify: host tests, and an in-kernel test
  that suspends and resumes a cell in debt; each fails without the move.
- [ ] 1.3 In-kernel tests: CPU time over 20 periods at least, on 1 and 4 CPUs,
  caps of 0.05 and 0.5, with and without long calls; each fails on main.
- [ ] 1.4 A held cell is killed, suspended and ended by a signal at once.
- [ ] 1.5 Instruction counts: `cell.switch`, `shares.switch` and
  `cell.pipe_rtt` unchanged; the cost of a capped slice stated.
