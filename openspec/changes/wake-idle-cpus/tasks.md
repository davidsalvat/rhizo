# Tasks

- [ ] 1.1 In-kernel test `cells_due_together_run_together` (4 CPUs), failing
  on main. Verify: `cargo xtask test --only ktest-smp` on both architectures.
- [ ] 1.2 `cover` wakes an idle CPU while cells are runnable. Verify: the
  test passes, `idle_cpus_wake_only_for_deadlines` and
  `idle_cpus_outside_a_set_wait` still do, and the
  instruction counts of `cell.switch` and `cell.pipe_rtt` are unchanged.
