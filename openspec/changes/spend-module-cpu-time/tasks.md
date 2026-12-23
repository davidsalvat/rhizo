# Tasks

## 1. Tree

- [ ] 1.1 `rhizo-cap`: `module_spent`, its record made with the first module child, `spend` up to the root through module children, and an add with no CPU time refused under a bounded budget (D1, D2); verify `cargo test -p rhizo-cap modules_spend_their_time`, a property test over random trees with nested module children and allocations that fail at any point: no cell's free budget changes when time is spent, time past a limit is spent down to a budget of zero, every parent of a module child has its record until the child ends, whatever else adds or drops records (network budgets, deadlines, promotions, ends of other cells), a refused add changes nothing, `check` holds, and what a root's subtree can use in all never grows
- [ ] 1.2 `rhizo-cap`: copies, `spec` and `set_modules` (D3, D4); verify `cargo test -p rhizo-cap copies_get_what_is_left`
- [ ] 1.3 `rhizo-cap`: `plan_reparent` and `make` spend the time the subtree used (D7); verify `cargo test -p rhizo-cap a_move_pays_for_the_time_used`, a property test over random trees, uses past the limits included, and moves by the host and by cells: each cell's limit and what it may use itself are exactly the sums of D7 (unchanged but for a parent of a cell past its limit, which loses the excess or all it had), in whatever order the cells are listed, no reservation exceeds what it is carved from, no limit becomes unlimited, a refused move changes nothing, and what all roots can use never grows

## 2. Kernel

- [ ] 2.1 `settle` spends for module children too; in-kernel test in `kernel/src/tests/modules.rs`, failing before: an agent adds a module that spins, ends it and adds it again until refused with `EDQUOT`, in the ways a cell can end (killed, its snapshot dropped, by itself, below another module), and saved and loaded in between; a second one adds a module with the least CPU time over and over, which always ends past its limit, and shows that all of it is paid and that the adds end; verify `cargo xtask test --only ktest` on both architectures
- [ ] 2.2 `cargo xtask bench --icount-only` on both architectures: no gated count beyond its threshold
- [ ] 2.3 `rhizo ps --tree` shows the budget in force (D5); test in `kernel/src/tests` through the control kernel's `TreeInfo`, or in `cli` if it reaches it; verify `cargo xtask test --only ktest`
- [ ] 2.4 Counts at a move, live, suspended and frozen (D7); in-kernel tests in `kernel/src/tests/shares.rs`, failing before: a cell with a child moved between two parents, a file loaded as a root and then moved, a cell moved while suspended, one with nothing left, a template moved and copied, and a refused move; verify `cargo xtask test --only ktest` on both architectures
- [ ] 2.5 `docs/cell-hierarchy.md`: the module budget's CPU time is spent for good, and nothing renews it
