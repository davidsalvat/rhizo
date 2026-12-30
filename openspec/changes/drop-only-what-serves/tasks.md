# Tasks

x86_64 only: AArch64 is frozen (#867).

## 1. The limit answers first (D1)

- [x] 1.1 `mmap`, `brk` and `MAP_FIXED` look at the limit alone for a cell that has one. Verify `cargo test -p rhizo-abi a_limit_answers_for_its_cell`
- [x] 1.2 The same in the kernel, page faults and growing stacks included. Verify the in-kernel `a_request_memory_cannot_serve_drops_nothing` and `a_cell_within_its_limit_drops_nothing` on 1 and 4 CPUs

## 2. As much as is missing (D2 to D4)

- [x] 2.1 The page cache gives as many pages as asked for, none that a cell maps. Verify `cargo test -p rhizo-abi as_many_pages_go_as_are_asked_for`
- [x] 2.2 The kernel counts what a drop frees before it drops, under one hold of the locks, and remembers a refusal while it holds. Verify the in-kernel `a_request_that_fits_drops_only_what_it_needs` and `what_becomes_unused_serves_a_request_refused_before` on 1 and 4 CPUs

## 3. The kernel's part of a cell's request (D5)

- [x] 3.1 The room of queues and shares, and the tables and records of a child or a copy, come from the reserve, down to a quarter, or are refused. Verify the in-kernel `children_made_again_and_again_drop_nothing` and `a_child_past_the_reserve_is_refused` on 1 and 4 CPUs, and `a_template_without_room_refuses_after_the_others_copied`: asked again, no cell copies. Several CPUs asking at once leave the quarter: `a_quarter_of_the_reserve_stays_whoever_asks` on 4 CPUs

- [x] 3.2 The heap's idle pages serve a request before anything goes, the reserve is used or it is refused (D6). Verify the in-kernel `idle_heap_pages_serve_a_request` on 1 and 4 CPUs

- [x] 3.3 A page within a limit drops nothing while a quarter of the reserve is left, and is never refused (D5). Verify the in-kernel `cells_get_what_they_were_promised_as_the_reserve_goes` on 1 and 4 CPUs

- [x] 3.4 A parked cell's tables are asked for whole, and drop only what serves them (D5). Verify the in-kernel `a_parked_cell_drops_only_what_its_tables_lack` on 1 and 4 CPUs

- [x] 3.5 Cells that wait look through what is kept in vain once a second at most (`wait-for-parked-tables`, D2). Verify the in-kernel `cells_that_wait_look_in_vain_once_a_second` and `what_only_a_drop_frees_reaches_a_waiting_cell` on 1 and 4 CPUs

## 4. Cost

- [x] 4.1 `cargo xtask bench --icount-only`: page faults and spawns stay within 0.2 % (`child_spawn` 30 higher, accepted by the coordinator); no metric is of `mmap` alone. The pull request gives the cost of loading an executable and a file page again, and design D3 that of a refused request

## 5. The kernel's own lists (D7)

- [x] 5.1 The runner checks after every test that the kernel stayed within its reserve. Verify `--only ktest`, `--only ktest-smp` and `--only ktest-past-reserve`
- [x] 5.2 The list of shared pages is asked for whole. Verify the in-kernel `a_list_of_shared_pages_is_asked_for` on 1 and 4 CPUs
- [x] 5.3 What a cell counts for its queues drops nothing while a quarter of the reserve is left. Verify the in-kernel `a_queue_fills_with_a_quarter_of_the_reserve` on 1 and 4 CPUs
- [x] 5.4 `cargo xtask bench --icount-only --check`: no metric is higher than on main by more than 0.2 %
- [x] 5.5 Of what an operation sets aside, the cell's own part counts once (D8). Verify `cargo test -p rhizo-cell a_cells_own_part_is_promised_once` and the in-kernel `the_cells_own_part_counts_once` and `a_cells_own_part_is_promised_once` on 1 and 4 CPUs
