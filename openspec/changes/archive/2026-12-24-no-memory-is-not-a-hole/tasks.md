# Tasks

- [x] 1.1 A page comes back whole or not at all; verify `cargo test -p
  rhizo-snapshot`: `a_large_page_without_enough_frames_is_restored_later`
- [x] 1.2 The pager's three answers and every caller of it; verify `cargo test
  -p rhizo-abi`: `a_page_with_no_memory_to_restore_is_not_taken_for_a_hole`;
  and in-kernel, on both architectures,
  `a_page_short_of_frames_is_restored_later`
- [x] 1.3 The path of a page that is there costs nothing more: the instruction
  counts of resume and of the first touch of a page, on both architectures, in
  the pull request
