# Tasks

Each in-kernel test is first run without the change and fails for the
reason the proposal gives; the pull request shows both results.

## 1. The account

- [x] 1.1 `rhizo-cell` and `rhizo-mm`: the pot, the steps of D2 and the count of a fork (D1). Verify `cargo test -p rhizo-cell -p rhizo-mm` with a property test over real page tables, against a model of who maps which frame: families that fork, write, unmap and end their copies, host forks and forks from within, 2 MiB pages split, given back in pieces and promoted (D2), also at the limit with no 2 MiB block free, suspends and resumes, pages of the page cache, the limits of members set, removed and set again (D2), and a neighbour that takes all it may; and a snapshot dropped in the middle of a copy (D6). After every step `RESERVE` is at most the free frames, counts and pots match the model, each subtree is within its limit, and nothing within a limit is refused
- [x] 1.5 The same for what makes pages the host's: roots and children frozen, copied and their templates dropped (D3), and the first limit of a cell that shares pages nobody counts, with a member that ends after a fork by another (D2). Verify with those steps in the property test of 1.1
- [x] 1.2 Figures before the kernel's part, with a throwaway build on both architectures: the table of D2; and instructions per frame taken and given back with `RESERVE` under the allocator's lock and without, and one run of four cells taking and giving back frames on 4 CPUs. Verify that they are in the pull request and in D2 and D5
- [x] 1.3 Kernel: `RESERVE` changed with the frames a cell takes, gives back or copies, under the allocator's lock (D5). Verify the in-kernel `reserved_cells_take_large_pages_at_once` on 4 CPUs with `cargo xtask test --only ktest-smp` on both architectures

- [x] 1.4 Kernel: the counts of 2 MiB pages in pieces (D2), the size in `share`, `try_share` and `is_shared`. Verify the in-kernel `parts_of_a_split_page_come_back_one_by_one` with `cargo xtask test --only ktest` on both architectures and `cell.large_write_bytes` unchanged
- [x] 1.6 Kernel: admission of a root, of a host's copies and of a volume checks and sets aside at once (D5). Verify an in-kernel test on 4 CPUs in which a cell without a limit takes frames while the host admits roots

## 2. Forks and templates

- [x] 2.1 Forks by the host and by cells, the refusal of D4, writes and unmaps through the pot (D2). Verify the in-kernel `memory_a_copy_still_holds_is_not_set_aside`, `a_cell_that_forks_itself_stays_within_its_limit`, `ended_forks_give_the_guarantee_back`, `a_limit_removed_and_set_again_adds_nothing`, `a_child_too_small_is_refused`, `a_fork_at_its_limit_splits_without_a_free_block` and `a_family_writes_its_pages_beside_a_hog` with `cargo xtask test --only ktest` on both architectures (done on x86_64; AArch64 is frozen, #867)
- [x] 2.2 Templates' pages are the host's (D3). Verify the in-kernel `a_limited_copy_counts_what_it_writes`, `running_copies_leave_memory_free_beside_a_limited_one` and `a_childs_template_gives_its_limit_back` on both architectures, and `cargo xtask test --only ktest-packages` in CI for the Python and numpy modules (done on x86_64; AArch64 is frozen, #867)
- [x] 2.3 Suspend, resume, `Lazy::finish`, `unshare_live` and the KV index's pot (D6, D2). Verify the in-kernel `a_reserved_root_resumes_beside_a_hog` and `a_full_copy_of_a_template_resumes_beside_a_hog`, lazily and eagerly, and `kv_frames_shared_are_set_aside`, on both architectures (done on x86_64; AArch64 is frozen, #867)
- [x] 2.4 A page of a resumed cell that is still shared when it comes back (`count-restored-cells`) goes to the family's pot: today it counts for nobody, also after the copy that shared it ends. Verify with an in-kernel test, on both architectures, that resumes a limited cell beside its copy, ends the copy, and sees the page counted; it fails before (`a_page_shared_as_it_comes_back_counts`; done on x86_64; AArch64 is frozen, #867)
- [x] 2.5 A cell's first limit from the host (D2): the walk that makes what it shares the host's and counts the rest; for a suspended cell what its snapshot tells, and the page tables it is resumed with. Verify the in-kernel `a_first_limit_while_running`, `a_first_limit_while_parked` and `a_first_limit_while_suspended`; they fail before (done on x86_64; AArch64 is frozen, #867)

- [x] 2.6 A move that copies checks that it all fits first, and is charged to who asked (D6). Verify the host tests `full_copy_shares_only_kept_pages`, `a_large_page_needs_room_for_its_table`, `a_full_cell_may_have_its_own_large_pages` and `what_a_move_sets_aside_is_enough`, and the in-kernel `a_family_moves_with_room_for_one_copy`, `a_move_keeps_its_room_while_others_take_the_rest`, `a_move_refused_copies_nothing`, `a_move_the_scheduler_has_no_room_for_copies_nothing`, `a_small_end_says_which_cell_it_does_not_keep`, `a_move_asked_again_copies_the_rest`, `a_template_without_room_refuses_after_the_others_copied` and `who_asks_for_a_move_pays_for_it` (done on x86_64; AArch64 is frozen, #867)
- [x] 2.7 What copies share with a root's template is the host's also after it ended, and so are the files of a file-only module that was unloaded (D3). Verify the in-kernel `what_copies_share_of_a_template_stays_the_hosts` and `files_of_an_unloaded_module_stay_the_hosts`, on 1 and on 4 CPUs (done on x86_64; AArch64 is frozen, #867)
- [x] 2.8 A copy of a published template that has not run copies its page tables and looks no page up (D6). Verify the in-kernel `only_a_published_template_lends_its_pages`, and `a_delta_keeps_its_pages_when_its_base_moves` for the pages lent to a delta file, on 1 and on 4 CPUs (done on x86_64; AArch64 is frozen, #867)
- [x] 2.9 The counts of a run that starts on an odd frame go down a word at a time too, after the first (`count_down`, D6); verify the host test `runs_count_as_one_by_one`, and that `workload.warm_insns` stays the same when the kernel grows by a page
- [x] 2.10 A cell's first limit counts what it changes from then on, wherever it runs (D2). Verify the in-kernel `a_first_limit_counts_what_a_copy_writes` and `a_first_limit_below_what_a_cell_holds` on 1 and 4 CPUs, and `rhizo policy --mem` and `rhizo fork --parent --mem` in the `control` step, on x86_64 (AArch64 is frozen, `freeze-aarch64`)

## 3. File data

- [x] 3.1 File blocks a copy holds go through a pot (D7). Verify the host tests `a_shared_block_is_set_aside_once_for_each_other_holder` (a property), `two_at_once_take_a_shared_block_once`, `a_block_two_give_up_at_once_is_kept_once` and `a_block_two_write_at_once_is_copied_once`, and the in-kernel `files_a_copy_still_holds_are_not_set_aside`, `files_copies_write_are_theirs`, `files_of_a_suspended_copy_are_its_own` and `a_cell_that_never_forks_is_never_refused` (done on x86_64; AArch64 is frozen, #867)

## 4. Cost

- [ ] 4.1 `cargo xtask bench --icount-only` on both architectures before and after, with `cell.fork_insns`, `cell.cow_fault` and `cell.fork_touch` in the pull request, and throwaway counts, with a limit and without, of a frame given back, a fork, the end of a cell and `freeze`. No baseline is raised
- [ ] 4.2 Count the tables of shared frames from the start of RAM, not from address 0. On AArch64 Firecracker RAM starts at 2 GiB, so 2 MiB of each VM's tables are never used and the host backs them from the first shared page. The price is a subtraction on the fork and fault paths: measure `cell.fork_insns`, `cell.cow_fault` and `cell.resume_insns` on both architectures, and decide by them
- [ ] 4.3 The walk at a first limit (D2) in parts, so that other cells of the CPU run between them, or its time on a real machine for the largest cell without a limit a VM can hold in 4 KiB pages, showing that it is not needed. 5 ms at about 600 MiB is an estimate from instruction counts

## 5. After this change

- [ ] 5.1 A change of its own, with its own design: a suspended cell's snapshot keeps the file blocks themselves, encoded only when it is exported. Since `resume-files-once` a resume is refused when memory lacks the room to hold file data encoded and decoded at once, although the cell's limit covers that data once: the limit promised room that is not there when the cell comes back
