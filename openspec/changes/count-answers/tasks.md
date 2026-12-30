# Tasks: count-answers

- [x] 1.1 Requests and approved adds at the cost of the cell that asked (D1,
  D2). Verify: in-kernel tests in `kernel/src/tests/answers.rs` on 1 and 4
  CPUs: the asker's CPU time and nobody else's for a channel made, one
  refused and a child, its limit, its cap with the
  cells below and above it, a cell that ends while it is answered, an add
  approved later. Each fails without its charge.
- [x] 1.2 Work done for a cell counts in full and is not a slice (D1).
  Verify: host tests `work_done_for_a_cell_is_not_a_slice`,
  `work_of_the_kernel_is_paid_in_full` and the property test
  `work_keeps_to_the_weights`.
- [x] 1.3 The cost of a request (D3). Verify: `cell.child_spawn_insns` and the
  other counts against main.
