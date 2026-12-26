# Tasks

- [ ] 1.1 `slice_start` in `rhizo-sched`, with a test of its bounds
- [ ] 1.2 The quota counts from when the CPU took the cell, and a slice starts
  where the last one counted ended. In-kernel tests on 1 and 4 CPUs:
  `short_slices_are_charged_whole` (fails before) and
  `what_comes_before_a_slice_weighs_little`
- [ ] 1.3 The gated instruction counts of a switch stay within their gate on
  both architectures
