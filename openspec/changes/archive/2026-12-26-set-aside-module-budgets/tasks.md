# Tasks

- [x] 1.1 Set aside what is left of a module budget; verify
  `cargo test -p rhizo-cell quota` and the in-kernel tests
  `module_budgets_are_set_aside` and `a_module_runs_beside_a_greedy_neighbour`,
  which fail without it.
- [x] 1.2 Admit a changed limit for what it grows by; verify the in-kernel
  test `limits_change_in_a_full_machine`.
- [x] 1.3 Refuse no limit to a cell with a module budget; verify
  `cargo test -p rhizo-cap modules`.
