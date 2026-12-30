# Tasks

- [x] 1. `rhizo-fs` and `rhizo-cell`: what a cell shares of its files, found and copied from a place on (D1, D2), and its part of what is set aside (D3). Verify: `cargo test -p rhizo-fs leaving` and `cargo test -p rhizo-cell file_tests`.
- [x] 2. A parent's end, whole and in parts (D1 to D3). Verify, on 1 and on 4 CPUs (done on x86_64; AArch64 is frozen, #867), the in-kernel tests `promoted_cells_have_files_of_their_own`, `promoted_cells_at_their_limit_are_kept` and `a_promoted_cell_is_written_beside_and_killed_half_way`; `cell.promote_files_us` in `cargo xtask bench`, and `cell.fork_with_files_insns` level with main.
- [ ] 3. The host's placement of a cell (D4). Verify an in-kernel test.
- [ ] 4. Moves of subtrees through a walk (D4). Verify in-kernel tests with a kill half way, the end of the destination half way, and a second move asked for meanwhile.
- [ ] 5. The pages of one cell copied in parts, with the place kept as for files (D2). Verify an in-kernel test that no part copies more than its time allows.
