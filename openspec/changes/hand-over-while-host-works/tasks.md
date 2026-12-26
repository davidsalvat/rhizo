# Tasks

- [x] 1.1 In-kernel test `a_sleeping_cell_wakes_while_the_host_works` (4
  CPUs), for both ways a cell is left asleep. Verify: each fails without 1.2,
  and the test passes with it on both architectures.
- [x] 1.2 The first operation on a cell in a stop condition hands the boot
  CPU's part over. Verify: `a_placed_cell_wakes_an_idle_cpu` and
  `idle_cpus_wake_only_for_deadlines` still pass.
