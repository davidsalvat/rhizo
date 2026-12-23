# Tasks

- [x] 1.1 No page of a wipe range captured as clean, on both page sizes and encodings; verify `cargo test -p rhizo-snapshot wiped_after_a_tracked_save`, which fails without it
- [x] 1.2 The same through `madvise` in a cell, resumed both ways (`keeper wipe`); verify `cargo xtask test --only ktest`: `read_only_pages_changed_between_saves` fails without it
