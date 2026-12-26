# Tasks

- [x] 1.1 A resume in place takes memory, CPU time and sockets from the tree; verify the in-kernel tests `memory_lowered_while_suspended_holds`, `memory_raised_while_suspended_holds`, `sockets_limited_while_suspended_hold` and `cpu_time_limited_while_suspended_holds`, which fail without it
- [x] 1.2 A suspended cell counts for what it holds, and what is set aside follows its limit; verify `a_suspended_cell_keeps_what_it_holds`, which fails without it
- [x] 1.3 What held already: `budgets_set_while_suspended_hold` and, on four CPUs, `a_set_given_while_suspended_holds`
- [x] 1.4 `cargo xtask test` on both architectures, and `cargo xtask bench --icount-only`: no gated count beyond its threshold
