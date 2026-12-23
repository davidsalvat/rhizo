# Tasks

## 1. Parked sockets have an owner

- [x] 1.1 `rhizo-net`: `export` records the owner, `adopt` is the one way back, `import` takes nothing parked, `unpark` closes the owner's (D1); verify `cargo test -p rhizo-net`, with `a_parked_socket_is_its_cells_alone`
- [x] 1.2 `rhizo-snapshot`: records read from bytes name no parked socket (D2); verify `cargo test -p rhizo-snapshot parked_connections_stay_with_their_cell`
- [x] 1.3 The kernel adopts only for a cell suspended here; in-kernel tests, each failing before: `loaded_copies_take_no_connection` (a file, a file as a template, a subtree's file, a copy placed under a parent and a copy killed before or after its resume, the original whole after each), `a_loaded_copy_takes_no_connection_through_the_card`, `an_edited_file_names_no_endpoint`; verify `cargo xtask test --only ktest` on both architectures
- [x] 1.4 `cargo xtask bench --icount-only` on both architectures: every gate passes, fork and plain resume no worse; taking a parked socket back costs its owner and policy check (at most 0.23 % of a resume with sockets)
