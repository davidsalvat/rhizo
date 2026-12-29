# Tasks

- [x] 1. A parked cell refused its tables waits, whatever woke it (D1).
  Verify: the in-kernel tests `a_parked_cell_whose_wait_ends_waits_for_its_memory`
  and `a_parked_cell_at_its_limit_has_its_tables_back`, on 1 and 4 CPUs.
- [x] 2. Tries take turns (D2). Verify: the in-kernel test
  `parked_cells_take_turns_for_their_memory`, on 1 and 4 CPUs, and the
  instructions of a try.
- [x] 3. The host ends a standstill (D4). Verify: the in-kernel test
  `a_standstill_ends_with_what_the_host_frees`, on 1 and 4 CPUs.
- [x] 4. What it costs others. Verify: the `-icount` figures against the code
  before, none more than 0.1 % above.
