# Tasks

- [x] 1.1 The mark in the entry, set by steps and read by `zero_page` (D1, D4):
  verify `cargo test -p rhizo-mm mark`
- [x] 1.2 Templates marked by the host's loop (D2, D3): verify
  `threads_that_end_read_no_zeros_of_a_template` and, on 4 CPUs,
  `copies_made_while_zeros_are_marked`
- [x] 1.3 `cell.thread_end_insns` and `workload.node_advice_bytes`: verify
  `cargo test -p xtask` and `cargo xtask bench --icount-only`
- [x] 1.4 On real machines: `workload.node_warm_us` against the kernel before
  the advice, with and without marks, the longest step, the freeze, and the
  whole paired benchmarks without a metric that gets worse (but
  `breakdown.laptop.resume_turn_max_us`, D6)
