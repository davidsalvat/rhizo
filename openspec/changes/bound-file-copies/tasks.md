# Tasks

Each test is first run without the change and fails for the reason the
proposal gives; the pull request shows both results.

## 1. A cell's calls

- [x] 1.1 `rhizo-fs`: the checks of D1 for tables, inodes and objects, `owed` (D2), one walk to create and the last name dropped without a copy (D4). Verify `cargo test -p rhizo-fs` with a property test: over random operations on forks, every copy was asked for first, a refused operation leaves the tree as it was, and what a cell counts never passes what it holds
- [x] 1.2 `rhizo-abi`: calls ask, give the room and run again; `ENOMEM` and `ENOSPC` as in D1, the memory granted set aside until the operation is over. Verify `cargo test -p rhizo-abi` with a kernel that refuses: every call number on a cell that shares its tables leaves them shared, and `openat`, `mkdirat`, `unlinkat`, `renameat2`, `write`, `ftruncate`, `close`, `dup2`, `bind`, `epoll_ctl` and a pipe
- [x] 1.3 In-kernel `copies_of_names_cannot_fill_kernel_memory`: 200 forks of a cell with 4,095 names of 255 bytes each remove one; none panics the kernel and every frame comes back. Verify `cargo xtask test --only ktest` on both architectures
- [x] 1.4 In-kernel, on 4 CPUs: copies that change a large directory at once leave the kernel's reserve untouched, and a copy with no memory left ends and gives everything back. Verify `cargo xtask test --only ktest-smp` on both architectures
- [x] 1.5 `cargo xtask bench --icount-only` on both architectures: no gated count beyond its threshold, and the table of D4 again with the final code, the tables' check and the counting included; open, create and unlink do not rise

- [x] 1.6 A cell's tables are counted for it, and what its limit has set aside covers them (D2). Verify in-kernel `a_reserved_cell_changes_shared_files_beside_a_hog`, a limited cell beside the copies of 1.3, and `reserved_probe_beside_an_unlimited_hog`, on 1 and 4 CPUs on both architectures
- [x] 1.7 A restored cell's tables count once (D2). Verify the host test `restored_tables_are_counted_once` and in-kernel `tables_count_once_after_a_resume` on both architectures

## 2. The host and live views

- [x] 2.1 The host's operations ask, limits wait for a cell's own tables, and a fork's memory is set aside before its copies are made (D3). Verify the host tests `copies_are_asked_for` with the host's operations among the cells', `limits_of_a_copy_wait_for_its_own_tables` and `a_copys_cost_covers_its_handles`, and in-kernel `the_hosts_changes_to_copies_ask_for_memory` and `copies_with_handles_ask_for_their_tables` on both architectures
- [x] 2.2 What a cell with a memory limit copies of its tables, a directory, a block list, a pipe or an `epoll` list counts for it while others hold the old one (D2, lent); file data is left to D7 of `count-inherited-memory`. Verify the host tests `what_a_source_copies_counts_while_its_copy_holds_the_old`, `what_a_cell_lends_covers_what_it_took`, `what_a_lender_points_to_is_asked_for_too`, `what_a_cell_lends_is_bounded` and `a_full_list_of_what_is_lent_refuses_its_cell_alone`, the in-kernel tests `a_limited_source_pays_for_what_its_copy_holds` and `a_copy_asks_for_what_its_source_points_to` on both architectures, and `cargo xtask bench --icount-only`
- [x] 2.3 A live view's tables and directories (D3). Verify the host tests `a_kept_volume_is_asked_for` and `calls_on_a_kept_volume_are_refused_and_then_work`, and in-kernel `a_lost_view_is_copied_within_memory`, whose copies end without memory, on both architectures
- [x] 2.7 A view taken from a cell without the memory for tables of its own (D3): the cell ends, a template is dropped, and the revocation still succeeds. Verify in-kernel `a_view_is_taken_from_cells_without_memory` and `a_view_is_taken_from_a_template_without_memory` on both architectures
- [x] 2.5 Names not counted yet survive a resume in place: `Fs::uncounted` and `Fs::set_uncounted`. Verify the host test `restored_names_stay_uncounted`; `count-inherited-memory` calls them
- [x] 2.6 Copies that inherit no view share the source's files (D3). Verify the host test `copies_that_leave_their_views`, and in-kernel `copies_past_the_grants_share_the_files` and `a_child_without_views_shares_its_files`, with less memory left than the files take, on both architectures
- [x] 2.4 The slot of each block in a file's list counts for the cell (D2). Verify the host test `metered_count_matches_a_count_from_scratch`, which compares what a cell counts with its lists' capacity, and `cargo xtask bench --icount-only`

- [x] 2.8 A file the host writes into a cell counts against the cell's memory (D3). Verify the host test `copies_are_asked_for`, which compares what a write adds with what it said, and in-kernel `what_the_host_writes_into_files_counts` on both architectures
- [ ] 2.9 A cell that lends 16,384 things goes on instead of being refused (D2, lent): its limit pays for the list, and one call looks through 16,384 at most. Before a cell may hold more files than 4,096 (`add-images`), as the bound and the time to look through the list grow with them. Verify the host tests `a_cell_lends_more_than_one_look_takes`, `what_is_let_go_of_is_found_in_as_many_looks`, `what_is_lent_is_what_a_full_look_finds`, `the_list_of_what_is_lent_is_paid_for` and `a_limit_full_of_what_is_lent_refuses_its_cell_alone`, and the time of one look on the host

## 3. Cheaper copies

- [x] 3.1 Names shared by a directory's copies (D4). Verify the figures of D4, and `cargo xtask bench --icount-only` on both architectures: no gated count beyond its threshold
