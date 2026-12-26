# Tasks

Code starts after #504 and task 1.6 of `count-inherited-memory` are in
main (design D8); `sched.rs` is a hotspot.

## 1. The tree (`rhizo-cap`)

- [x] 1.0 Measure on main, at 65,000 cells: the cascade of a cell's end, the promotion of 1,024 single-cell children (`CHILDREN_MAX`), of 64 children of 1,015 cells each and of one child with 65,023 below, and the suspend of the largest cell (1 GiB VM) (Context, D6); the removal of stopped cells from the sleepers' list, measured on the host (D3: 12.0 µs a take in random order, so the walk gets a stopped table); verify the figures are in the design before 1.1
- [x] 1.1 The seal, the closing mark and `pending` (one flags byte with `module` and `moduled`, `Node` still 64 bytes), `Tree::closing_top` and `Error::Closing`: children, modules, copies, moves, limits, egress and CPU sets refused under a closing top (D1); verify `cargo test -p rhizo-cap closing`
- [x] 1.2 Dead nodes: an end under a closing top keeps the node, keeps its charges, and leaves its children's policies to the walk (D1); verify `cargo test -p rhizo-cap closing_end`
- [x] 1.3 The post-order cursor for kill, suspend and end walks, an end walk leaving its `promote` children to its top's removal (one `Tree::end`, which seals and marks what it promotes; decided by the coordinator), and a dead node's children's policies in a suspend (D2); a property test that a walk visits every node of a random subtree once, children first, whatever nodes die meanwhile, and that an end walk leaves the tree one end leaves; verify `cargo test -p rhizo-cap walk`

## 2. Stopping cells (kernel)

- [x] 2.0 `rhizo-sched`: a removal from the middle of the sleepers leaves a hole, which the next compaction drops (D3); verify `cargo test -p rhizo-sched` and a host benchmark of 65,000 removals in random order, against the 12.0 µs a take of main, with `cell.switch_insns` level with main
- [x] 2.1a `rhizo-sched`: the stopped table (`Stopped<T>`: keyed index, places, no tombstones, a room reserved once and never grown, file, take, wakes applied in place, put back by parts, a full place a `debug_assert`) (D3); verify `cargo test -p rhizo-sched` and a host property test of the bookkeeping (`proptest` over random open, seal, wait, count, mark, stop, sleep, wake, borrow, fork, exit, part, put back and end over a random tree, with the real table: every put within its room, no cell under a mark left to run, a lookup probing the one table that holds the cell, no wake lost, no stopped cell left once every walk ended), as the design's model, shown failing with any one bookkeeping step removed
- [ ] 2.1b `WALKS` and `Shared::closing`; stopped tables owned by the outermost marked walk, sized by the walk's count taken once the walks inside it ended, reserved as cells take memory, plus room in the run queue, found until freed; the pick and `Gangs::join` look a cell of a closing domain up in the lent tree and file a closing one at its place; `take_cell` and `requeue` keep a borrowed cell's place; wakes applied in the table (D3); verify the in-kernel tests `input_to_a_stopped_cell_keeps_its_place` and `overlapping_walks_never_run_a_stopped_cell`, and `cargo xtask bench --icount-only` on both architectures with `cell.switch_insns` level with main
- [ ] 2.2 The walk's first part wakes the CPUs running cells of the subtree (D3); verify the in-kernel test `a_closing_gang_stops_within_a_slice` on both architectures (`ktest-smp`)

## 3. Walks in parts (kernel)

- [ ] 3.1 `Host::begin_walk`: a peek of one part's worth of nodes, then the seal, the wait for the walks open inside, the count in parts, the reservation and the mark (D3), a walk that small done in the turn with no table, a kill or end that cannot reserve its table going on unmarked until it can (D3), parts of at most 512 ends or 64 suspends or 5 ms, a part belonging to the turn and going on to the next open walk, the loop running cells between parts for as long as the part took (D2, D5, D6); verify the in-kernel tests `a_forking_cell_under_a_killed_top`, `other_domains_keep_their_slices_during_a_kill` and `a_kill_beside_a_stream_of_small_ends`
- [ ] 3.2 `settle` does the first part itself and opens an end walk only for what is left: cascade and promotion by parts (D2); verify the in-kernel tests `a_cell_exiting_above_thousands_ends_them_by_parts` and the cascade and promote tests of `cell-hierarchy`, and `cargo xtask bench --icount-only` on both architectures with `cell.crowded_end_insns` and `cell.crowded_kill_insns` level with main
- [ ] 3.3 The end of a suspend walk: the mark cleared, `kept` and the stopped cells put back; a walk given up puts everything back (D4); verify the in-kernel tests `suspend_tree_is_one_moment`, `a_cell_that_cannot_be_suspended_runs_again`, `a_parent_exiting_under_a_suspended_top_is_promoted_when_reached` and `a_cascading_child_under_a_suspended_top_ends`
- [ ] 3.4 Walks that meet: the seal at once and the wait, sealed, for inner walks before the count and the mark, a kill under a walk still counting waiting for its mark, a kill inside a marked suspend, busy otherwise, `pending` tops and the reserved record when a kill or an end has no memory for its own (D5); verify the in-kernel tests `a_kill_from_above_waits_for_a_suspend`, `a_kill_inside_a_suspend`, `a_kill_inside_a_suspend_whose_cells_all_stopped` and `a_second_suspend_below_is_busy`
- [ ] 3.5 The control kernel: `kill --tree` and `suspend --tree` answer at their walk's end, the expiry opens walks, the audit records (D5, D7); verify `cargo xtask test --only control` and the deadline tests of `add-budgets-v2`
- [ ] 3.5a `rhizo kill --signal --tree` (task 3.2 of `add-signals`, `kernel/src/control/signals.rs`) is one more walk over a subtree that holds the boot CPU for its whole length: by parts as `kill --tree`, its one audit record written at the walk's end (D5, D7); verify `cargo xtask test --only control`
- [ ] 3.6 `Host::kill_tree` and `suspend_tree` run every part, for the tests and `held.rs` only (D5); verify `cargo xtask test --only ktest` on both architectures

## 4. Measures

- [ ] 4.1 `cell.tree_kill_part_insns` and `cell.tree_suspend_part_insns` in `cargo xtask bench`, one full part in a crowded host (D6); verify `cargo xtask bench --icount-only` on both architectures; the baseline entries go in the next baseline pull request
- [ ] 4.2 A kill (with all 65,000 cells stopped among the sleepers), a suspend and a cascading end of 65,000 cells timed before and after, the longest part, and the suspend of the largest cell, in the pull request
