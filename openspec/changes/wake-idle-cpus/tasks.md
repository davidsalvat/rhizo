# Tasks

- [ ] 1.1 In-kernel test `cells_due_together_run_together` (4 CPUs), failing
  on main. Verify: `cargo xtask test --only ktest-smp` on both architectures.
- [ ] 1.2 `cover` wakes an idle CPU for each cell beyond the first that the
  look at the sleepers made runnable. Verify: the test passes,
  `idle_cpus_wake_only_for_deadlines` and `idle_cpus_outside_a_set_wait`
  still do, and the instruction counts of `cell.switch` and `cell.pipe_rtt`
  are unchanged.
- [x] 1.3 In-kernel test `a_placed_cell_wakes_an_idle_cpu`, for the wake-up
  that placing a cell sends already. Verify: it fails without that wake-up.
- [ ] 1.4 Metric `sched.due_together_us` (4 cells due at one moment, 2 ms of
  work each) with its row in `bench/README.md`; its baseline once main has
  ten runs. Verify: `cargo xtask bench` prints it, and it is lower than
  without 1.2.
