# Tasks

- [x] 1. One limit for the whole wait (D1). Verify: the in-kernel test
  `a_wait_ends_while_reports_go_on`, which without the limit still waits after
  10 s.
- [x] 2. A parked cell's tables rebuilt where it is filed (D2). Verify: the
  in-kernel tests `a_parked_cell_operated_on_waits_for_a_report` (on 4 CPUs)
  and `a_refused_operation_leaves_a_parked_cell_waiting`.
- [x] 3. What it costs. Verify: `cell.resume_insns`,
  `cell.child_spawn_insns` and a parked cell's suspend within a few
  instructions of before under `-icount`.
