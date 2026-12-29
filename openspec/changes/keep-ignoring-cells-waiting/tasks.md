# Tasks

- [x] 1. Which signals end a waiting cell (D3). Verify: the host test
  `signals_notice_ends_what_it_says`.
- [x] 2. A parked cell filed as it was (D1). Verify: the in-kernel tests
  `a_signal_a_cell_ignores_leaves_it_waiting` and
  `a_host_wake_up_with_nothing_to_end_leaves_a_cell_waiting`, on 1 and 4 CPUs.
- [x] 3. A handled signal waits with its cell, and one that ends it ends it
  (D2, D3). Verify: the in-kernel tests
  `a_signal_waits_for_a_parked_cells_memory` and
  `a_signal_that_ends_a_parked_cell_ends_it`, on 1 and 4 CPUs.
- [x] 4. What it costs. Verify: the instructions of a signal to a cell that is
  not parked, and `cell.child_spawn_insns`, within a few of before.
