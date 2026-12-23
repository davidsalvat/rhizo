# Tasks

## 1. Tree

- [ ] 1.1 `rhizo-cap`: `module_spent`, its room made when a module child is added, and `spend` up to the root through module children (D1, D2); verify `cargo test -p rhizo-cap modules_spend_their_time`, a property test over random trees with nested module children: no cell's free budget changes when time is spent, `check` holds, and what a root's subtree can use in all never grows
- [ ] 1.2 `rhizo-cap`: copies, `spec` and `set_modules` (D3, D4); verify `cargo test -p rhizo-cap copies_get_what_is_left`

## 2. Kernel

- [ ] 2.1 `settle` spends for module children too; in-kernel test in `kernel/src/tests/modules.rs`, failing before: an agent adds a module that spins, ends it and adds it again until refused with `EDQUOT`, in the ways a cell can end (killed, its snapshot dropped, by itself, below another module), and saved and loaded in between; verify `cargo xtask test --only ktest` on both architectures
- [ ] 2.2 `cargo xtask bench --icount-only` on both architectures: no gated count beyond its threshold
- [ ] 2.3 `docs/cell-hierarchy.md`: the module budget's CPU time is spent for good, and nothing renews it
