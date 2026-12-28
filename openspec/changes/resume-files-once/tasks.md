# Tasks

Each test is first run without the change.

- [x] 1.1 `rhizo-mm` and `rhizo-snapshot`: a large heap block gives back its last pages; `restore_room`, `handles_room` and `capture_room`; `forget_sections`. Verify the host tests `a_large_block_shrinks_in_place`, `restoring_takes_what_was_said`, `capturing_takes_what_was_said` and `pages_come_back_without_the_sections`
- [x] 1.2 Kernel: every path of D2 sets its room aside, and a lazily resumed cell keeps only its pages (D3). Verify the in-kernel `a_resume_without_room_for_its_files_is_refused`, lazily and eagerly, `a_template_without_room_for_its_files_is_refused`, `a_suspend_without_room_for_its_files_is_refused` and `a_resumed_cell_holds_its_files_once`
- [x] 1.3 `cargo xtask bench --icount-only`: `cell.suspend_insns`, `cell.resume_insns` and `cell.resume_eager_insns` before and after in the pull request, none beyond its threshold
