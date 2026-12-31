# Tasks: long-slices

- [ ] 1.1 Time past two ticks is not a slice (D1, D2). Verify: host tests
  `time_past_two_ticks_is_not_a_slice` and `a_slice_is_two_ticks_at_most`; the
  property tests `stretched_slices_stay_within_one_slice` and
  `many_domains_stay_within_one_stretched_slice` with the new bound, 20,000
  cases on two seeds; `cell.switch_domains_insns` against main.
- [ ] 1.2 The length of `children_a_cell_asks_for_share_its_part` (D3). Verify:
  on 1 and 4 CPUs, and with a slice stretched in the run.
