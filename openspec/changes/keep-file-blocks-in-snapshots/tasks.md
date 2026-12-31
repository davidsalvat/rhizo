# Tasks

Each test is first run without the change. x86_64 only: AArch64 is frozen (#867).

- [ ] 1.1 The metric `cell.files_cycle_insns` (D6), with its figure on main in the pull request
- [ ] 1.2 `rhizo-fs`: encoding with marks and a list, decoding with it, and the room of both. Verify the host tests `blocks_kept_come_back_shared` (a property over random files: the decoded files equal the encoded ones and share each block), `a_mark_from_outside_is_refused` and `the_room_of_kept_blocks_has_no_data`
- [ ] 1.3 `rhizo-snapshot`: captures that end the cell keep blocks; export, export in steps, `move_to`, `set_files` and `forget_sections`. Verify the host tests `a_file_is_the_same_with_kept_blocks` (random files: both exports give today's bytes) and `a_moved_snapshot_shares_no_block`
- [ ] 1.4 Kernel: suspend, resume and what counts (D3, D4); `Uncounted` goes. Verify the in-kernel `a_resume_needs_no_room_for_file_data`, `a_suspended_copy_shares_its_files`, `file_data_is_counted_once_across_suspends` (random writes, forks, suspends, resumes and ends: the host's count is back where it started) and `a_moved_cell_has_file_data_of_its_own`, on 1 and on 4 CPUs, and the tests of `resume-files-once`, `count-written-blocks` and `suspend-notes-take-room` unchanged
- [ ] 1.5 `cargo xtask bench --icount-only`: `cell.files_cycle_insns`, `cell.suspend_insns`, `cell.resume_insns` and `volume.suspend_copies_insns` before and after in the pull request, none beyond its gate
