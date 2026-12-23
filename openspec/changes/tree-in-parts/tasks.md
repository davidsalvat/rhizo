# Tasks

Code starts after #504 and task 1.6 of `count-inherited-memory` are in
main (design D8); `live.rs` and `sched.rs` are hotspots.

## 1. The tree (`rhizo-cap`)

- [ ] 1.1 The closing mark, `Tree::closing_top` and `Error::Closing`: children, modules, copies, moves, limits, egress and CPU sets refused under a closing top (D1); verify `cargo test -p rhizo-cap closing`
- [ ] 1.2 Dead nodes: an end under a closing top keeps the node, promotes nothing, keeps its charges until removed (D1); verify `cargo test -p rhizo-cap closing_end`
- [ ] 1.3 The post-order cursor: first leaf, successor, removal of the cursor's node; a property test that the walk visits every node of a random subtree once, children first, whatever nodes die meanwhile (D2); verify `cargo test -p rhizo-cap walk`

## 2. Stopping cells (kernel)

- [ ] 2.1 `Live::above`, written with `pid` and `domain`; `WALKS`, `Shared::closing` and `Shared::stopped`; the pick and `Gangs::join` take out a closing cell (D3); verify `cargo xtask bench --icount-only` on both architectures: `cell.switch_insns` level with main
- [ ] 2.2 The walk's first part wakes the CPUs running cells of the subtree (D3); verify the in-kernel test `a_closing_gang_stops_within_a_slice` on both architectures (`ktest-smp`)

## 3. Walks in parts (kernel)

- [ ] 3.1 `Host::begin_walk`, parts of at most 512 ends or 64 suspends or 5 ms, open walks taking turns, the loop running cells between parts for as long as the part took (D2, D6); verify the in-kernel tests `a_forking_cell_under_a_killed_top` and `other_domains_keep_their_slices_during_a_kill`
- [ ] 3.2 The end of a suspend walk: the mark cleared, `kept` and `stopped` put back; a walk given up puts everything back (D4); verify the in-kernel tests `suspend_tree_is_one_moment`, `a_cell_that_cannot_be_suspended_runs_again` and `a_parent_exiting_under_a_closing_top_promotes_nothing`
- [ ] 3.3 Nesting: take-over from above, a kill inside a suspend walk, busy otherwise (D5); verify the in-kernel tests `a_kill_from_above_takes_over_a_suspend` and `a_second_suspend_below_is_busy`
- [ ] 3.4 The control kernel: `kill --tree` and `suspend --tree` answer at their walk's end, the expiry starts walks, the audit records (D5, D7); verify `cargo xtask test --only control` and the deadline tests of `add-budgets-v2`
- [ ] 3.5 `Host::kill_tree` and `suspend_tree` run every part, for the tests and `held.rs` only (D5); verify `cargo xtask test --only ktest` on both architectures

## 4. Measures

- [ ] 4.1 `cell.tree_kill_part_insns` and `cell.tree_suspend_part_insns` in `cargo xtask bench`, one full part in a crowded host (D6); verify `cargo xtask bench --icount-only` on both architectures; the baseline entries go in the next baseline pull request
- [ ] 4.2 A kill and a suspend of 65,000 cells timed before and after, and the longest part, in the pull request
