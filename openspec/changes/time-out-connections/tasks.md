# Tasks

- [x] 1.1 `rhizo-net`: connections time out on their own clock and say so, also after a resume and in a copy (D1, D2); verify `cargo test -p rhizo-net a_connection_nobody_answers_times_out`, which fails without it
- [ ] 1.2 In-kernel test `a_connection_nobody_answers_times_out`: `connect` without blocking, `poll` and `SO_ERROR`, and a blocking `connect`, as on Linux; a cell blocked in it is killed; verify `cargo xtask test --only ktest` on both architectures
- [ ] 1.3 `cargo xtask bench --icount-only` on both architectures: no gated count beyond its threshold
