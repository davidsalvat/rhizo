# Tasks

- [x] 1.1 `new_id` refuses past the last identifier, and moves are refused then; verify `identifiers_are_never_used_twice` (`cargo xtask test --only ktest`, both architectures) fails with the counter that wraps and passes with it
- [x] 1.2 The cost of a fork, a resume and a child before and after; verify `cargo xtask bench --icount-only --check` passes with the baseline unchanged
