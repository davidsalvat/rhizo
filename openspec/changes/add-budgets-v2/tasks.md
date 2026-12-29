# Tasks

Tasks 1.1, 1.2 and 1.3 share no file and can be done in parallel. Task 2
needs 1.1 and 1.2; task 3 needs 1.3 and 2; task 5.1 needs nothing and goes first; task 4 needs 1.1 and snapshot
format versions 19 (`add-signals`) and 20 (`diff-save`) merged; task 6 needs 2 and 3 and touches `bench/baseline.json` and
`docs/security.md` only after asking the coordinator. Snapshot format
version 21 is reserved for this change.

## 0. Design

- [x] 0.1 Proposal, design and delta specs; verify `openspec validate add-budgets-v2 --strict`

## 1. Libraries

- [x] 1.1 `rhizo-cap`: `tree/budgets.rs` with `NetBudget`, owners, carving, `set_net`, `own_net`, promotion, and deadlines (`OnDeadline`, the clock, `set_deadline`, `pause`, `resume`, `next_deadline`, `take_expired`), time passed in, kept in `Tree::extras`; the calls in `add_copies`, `reparent`, `end`, `rekey` and `check` (D1, D3); property tests that every owner's carved budgets fit after any sequence of sets, moves, copies and ends, that a promotion creates no budget, and that a refused change leaves the tree as it was; verify `cargo test -p rhizo-cap budgets`
- [x] 1.2 `rhizo-net`: `budget.rs` with buckets per owner, the table of networks, charges in the card arms of `send`, `recv`, `send_datagram` and `connect_out`, the refill and wake-up in `poll_wire`, `drop_network` and `rename_network` (D2); host tests of the bound over intervals, end of file, whole datagrams, `ENOBUFS` on connections, and loopback never charged; verify `cargo test -p rhizo-net budget`
- [x] 1.3 `rhizo-control`: `Budgets` and the trailing record on `limits` in version 6, refused by `encode_as(5)`, with every decoding check (D7); verify `cargo test -p rhizo-control`

## 2. Kernel

- [x] 2.1 `kernel/src/cell/budgets.rs`: `Host::set_budgets` (network budget and deadline at the host's or a scoped request), networks given their buckets after every tree change once a budget was set (`tree_mut`), `NEXT_DEADLINE`, `deadline_due`, `Host::expired`, the clock paused at suspend and `freeze` and resumed at resume and copies of templates; one call in `handles.rs`, one each in `snapshot.rs` (D3, D4, D5, D9); verify `cargo xtask check`
- [x] 2.2 `kernel/src/tests/budgets.rs`: the rate and connections held through the card and loopback not charged, children sharing and carving, a refused budget, the deadline's clock across suspend and resume, the action on a subtree, copies and templates (the scenarios of `networking` and `cell-hierarchy`); verify `cargo xtask test --only ktest` on both architectures

## 3. Control plane

- [x] 3.1 `kernel/src/control/budgets.rs`: the `limits` record applied, the scoped checks (`control/tree.rs`'s match on `limits` reads `budgets` too: a scoped client only narrows, so a higher rate or more connections, removing a budget (`Some(None)`), a later or removed deadline, and `kill` traded for `suspend` are each refused, with a test each, in `Tree::narrows`), `server.expire()` with the `expired` audit record (kind 33, as reserved by the coordinator), the stop condition (D4, D7); verify `cargo xtask check`
- [x] 3.2 `rhizo run|load|policy --net-rate --net-conns --deadline --on-deadline`, with `run` and `load` holding egress at `none` until the budget is set and killing the cell on a refusal (D7); verify `cargo test -p rhizo-cli` and the `control` test step on both architectures, with a cell killed at its deadline and its audit record, and a cell run with `--egress full --net-rate` that tries the card from its first instruction and reaches it only once its budget is set (decision 5)

## 4. Snapshot

- [ ] 4.1 `rhizo-snapshot`: format version 21, the `budgets` part before `cpu`, `ROOM`, the checks, the upgrade from 20 and a recorded `version-20.rhz` (D6); verify `cargo test -p rhizo-snapshot budgets` and `version_20_file_upgrades`
  Version 21 and `version-20.rhz` went to another change since: this one needs
  a new number.
- [ ] 4.2 The kernel records the budget and the time left at capture and takes them at restore, a file's as restrictions (D3, D6); in-kernel tests of a round trip through a file; verify `cargo xtask test --only ktest` on both architectures

## 5. Live changes in saved files

A pull request of its own, ahead of the others (decision 9): it fixes a
bug on main.

- [x] 5.1 A test, failing first on main, that a suspended cell's changed limits reach its saved file; the control kernel records the tree section and quotas into a suspended cell's snapshot before exporting it (D5); the budgets join that record with task 4.2; verify the test and the `control` test step on both architectures

## 6. Benchmarks and security

- [x] 6.1 `net.budget_check_insns` and `net.tcp_rtt_budget_us`; `cargo xtask bench --icount-only` on both architectures before and after, no gated count beyond its threshold, `cell.snapshot_bytes` +24 (D8); figures in the pull request; the new metrics in `bench/baseline.json` after asking the coordinator
- [x] 6.2 `docs/security.md`: row 25, the card's timing channel and the threat model (D10), after asking the coordinator; verify the `docs` job

## 7. Changes of the tree

- [x] 7.1 A change of the tree updates only the budgets it touches (D11): what is left of each budget kept in `Tree::extras`, `Tree::take_touched`, `Net::follow_budgets` in place of `Net::set_budgets`, in the hold of the sockets' lock that changes the tree, and `NEXT_DEADLINE` from the clocks set; verify `cargo test -p rhizo-cap -p rhizo-net` with `budgets_are_those_of_the_whole_tree` and `budgets_hold_under_any_operations` holding it against the whole tree, `cargo xtask test --only ktest`, and `cargo xtask bench --icount-only` with no gated count beyond its threshold (x86_64 only: AArch64 is frozen, #867)

## 8. Programs that end at once

- [x] 8.1 `rhizo run` with a budget shows the output and the end of a program that ended before the budget came, and still kills one that lives and cannot have it (D7); verify the `control` test step (x86_64 only: AArch64 is frozen, #867)
