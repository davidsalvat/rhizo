# Tasks

- [x] 1.1 A cell that changes CPU takes along what it is owed; host test `small_cells_lose_nothing_as_they_go_about`
- [x] 1.2 New cells join the least loaded CPU; one that goes back or wakes looks for a better one, and one that waits is handed over; host tests `every_cell_gets_its_due_whatever_the_weights`, `the_one_that_waited_longest_for_its_weight_goes`, `a_cell_due_a_cpu_is_not_handed_on`, `nobody_is_left_behind_a_heavy_cell`, `cells_go_where_there_is_less`, `a_domain_that_comes_and_goes_takes_nothing`
- [x] 1.3 Cells that do not divide evenly take turns; host tests `cells_that_do_not_divide_evenly_take_turns`, `a_lag_does_not_go_round`, `time_without_work_does_not_count`
- [x] 1.4 CPU sets, caps and threads on several CPUs; host tests `cells_spread_within_their_sets`, `a_cell_that_a_cap_holds_does_not_weigh`, `a_cell_on_several_cpus_counts_once`
- [x] 1.5 A CPU looks after each 0.5 ms it ran; host tests `a_cell_that_wakes_beside_a_heavy_one_runs_soon`, `light_cells_do_not_wait_behind_a_heavy_one`, `sleepers_do_not_drive_others_about`, `a_pair_that_wakes_each_other_stays_together`
- [x] 1.6 One domain alone goes by the length of the queues; host tests `the_cells_of_one_domain_fill_the_queues_evenly`, `one_domain_or_two_over_and_over_buys_nothing`, `cells_made_as_roots_take_nothing_from_those_that_stay`
- [x] 1.7 The bounds of the wait; host tests `no_root_waits_more_than_eight_slices`, `a_crowd_of_roots_waits_no_longer_than_a_few`, `waits_grow_no_longer`
- [x] 1.8 `cargo xtask bench --icount-only`: `cell.switch_domains_insns` and `cell.switch_insns` no higher; the wakes `cell.futex_wake_ns` and `cell.ipi_wake_us` by weight and `density.wake_p99_us` on real machines, paired with main (1,223 for 1,228 and 829 for 830; -1.1 %, +0.8 %; `density.wake_p99_us` +0.0 % by turns and by weight, 16 pairs)
- [x] 1.9 `cargo xtask check`; the in-kernel tests on 1 and 4 CPUs (the areas `shares`, `hierarchy` and `isolation`; the whole suites with the joined run)
