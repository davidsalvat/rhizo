# Tasks

- [x] 1.1 `Fs::fstat` reports the description's number for a socket (D1); verify `cargo test -p rhizo-fs socket_numbers_are_the_cells_own`
- [x] 1.2 In-kernel test `socket_numbers_do_not_show_other_cells_sockets`, failing before: `fstat` and `statx` read the same beside a cell of another domain holding sockets; verify `cargo xtask test --only ktest` on both architectures
