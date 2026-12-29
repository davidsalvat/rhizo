# Tasks

x86_64 only: AArch64 is frozen (#867).

- [x] 1. The names a change of the kernel adds or takes count (D1), and what a
  cell asked for is refused past its limit (D2). Verify: in-kernel tests that
  fail before, on 1 and on 4 CPUs:
  `entries_count_for_the_cell_that_has_them`,
  `a_childs_entry_counts_once_it_has_ended`,
  `a_child_without_room_for_its_entry_is_refused`, `file_only_module`; and
  `an_entry_bound_at_load_counts_once`, for what a load binds.
- [x] 2. As many entries as a cell can have decode within what is asked for
  them. Verify: host test `as_many_entries_as_there_can_be_fit`.
- [x] 3. The instruction counts of spawns, forks, grants and views, before and
  after, in the pull request.
