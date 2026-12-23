# Tasks

- [x] 1.1 `keep_split`: a split page stays split in the hierarchy and its forks, others are promoted as before; verify `cargo test -p rhizo-mm fork_`
- [x] 1.2 No 2 MiB page backed across a wipe mark; verify `cargo test -p rhizo-abi no_large_page`, which fails without it
- [x] 1.3 `capture` zeroes only the part marked; verify `cargo test -p rhizo-snapshot wiped_in_part`, which fails without it
- [x] 1.4 Marks set by `madvise`, taken off by it and by `mmap`, and set on a page mapped whole again and split once more, through a fork and a resume (`parts`); verify `cargo xtask test --only ktest`: `a_large_page_wiped_in_part_loses_nothing_else` fails without it
