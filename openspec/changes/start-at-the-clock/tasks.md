# Tasks

- [x] 1.1 The clock of a domain on each CPU, with a property test of cells that
  come and go in every way (`cells_that_come_and_go_get_no_more_in_any_mix`),
  one of each way alone, and one of a cell that slept (each fails before)
- [x] 1.2 A cell that blocks briefly gets its part
  (`a_cell_that_blocks_briefly_gets_its_part`: fails before), and clocks far
  apart make no difference (`clocks_far_apart_make_no_difference`)
- [ ] 1.3 In-kernel test on one CPU and on four:
  `cells_that_come_and_go_get_no_more` (fails before)
- [ ] 1.4 The gated instruction counts of a switch stay within their gate
