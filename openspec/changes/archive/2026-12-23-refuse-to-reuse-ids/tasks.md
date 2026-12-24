# Tasks

- [x] 1.1 `new_id` refuses past the last identifier, and moves are refused then; verify `identifiers_are_never_used_twice` (`cargo xtask test --only ktest`, both architectures) fails with the counter that wraps and passes with it
- [x] 1.2 What a cell asks for stops at half; verify `a_cell_leaves_the_host_identifiers` fails without the check and passes with it, in the same step
- [x] 1.3 The cost of a fork, a resume and a child before and after; verify `cargo xtask bench --icount-only --check` passes with the baseline unchanged, on both architectures
