# Tasks

- [x] 1.1 In-kernel test `cells_due_together_run_together` (4 CPUs), failing
  on main. Verify: `cargo xtask test --only ktest-smp` on both architectures.
- [x] 1.2 `cover` wakes an idle CPU for each cell beyond the first that the
  look at the sleepers made runnable. Verify: the test passes,
  `idle_cpus_wake_only_for_deadlines` and `idle_cpus_outside_a_set_wait`
  still do, and the instruction counts of `cell.switch` and `cell.pipe_rtt`
  are unchanged.
- [x] 1.3 In-kernel test `a_placed_cell_wakes_an_idle_cpu`, for the wake-up
  that placing a cell sends already. Verify: it fails without that wake-up.
- [x] 1.4 Metric `sched.due_together_us` (4 cells due at one moment, 2 ms of
  work each) with its row in `bench/README.md`. Verify: `cargo xtask bench`
  prints it, and it is lower than without 1.2. Without and with it: 4,187 to
  4,323 and 2,189 to 2,285 us on a Xeon 6975P, 4,221 to 4,237 and 2,186 to
  2,204 on an EPYC 7763, 4,113 to 4,117 and 2,092 to 2,115 on an EPYC 9V45.
- [ ] 1.5 Its baseline, once main has ten runs.
