# Tasks: count-turns

- [x] 1.1 Polls that carry turns at the cost of their cells (D1, D2). Verify:
  host tests `frames_of_one_peer_are_counted_apart` and those of
  `crates/rhizo-accel/src/cost.rs` (never more than the poll took, nothing for a
  cell that ended); in-kernel test
  `a_turn_is_paid_by_its_cell` on 1 and 4 CPUs, which fails without the charge;
  `accel.token_rtt_us` and the instruction counts against main (D3).
