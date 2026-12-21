# Proposal

## Why

A cell's budget today covers memory, CPU time, sockets and descendants
(`add-cell-hierarchy`, design D4). Three things an operator of agents
needs are missing:

- **The network card has no budget.** Egress policies decide *where* a
  cell may connect, not *how much*. A cell allowed to reach its model
  can fill the card for every other domain (row 25 of the shared
  resources in `docs/security.md`, "accepted"), and can hold as many
  connections as its socket limit allows.
- **Nothing bounds how long a cell lives.** CPU time is limited, but an
  agent blocked on its model, or looping on `sleep`, uses none: it lives
  until the host kills it. Firecracker leaves this to the orchestrator;
  in Rhizo the kernel owns the cell, so it can keep the clock.
- **A change of limits does not always reach the snapshot.** `rhizo
  policy <id> --mem ...` changes a cell's limits live, within its
  parent's budget (protocol version 4). A suspended cell's limits change
  in the tree, but `rhizo save` writes the snapshot as it was captured
  at suspension, so the file carries the old limits.

## What Changes

- **A network budget per cell (design D1, D2).** It has two parts:
  bytes per second through the network card, and TCP connections
  through it open at once.
  - Carved from the parent like the other budgets. A child given its
    own budget takes it from its nearest ancestor that has one.
  - A child given none shares that ancestor's budget. So spawned
    children and module children keep working under a budgeted parent.
  - Enforced in `rhizo-net` on the card's path only, with one token
    bucket per direction. Loopback, Unix sockets and channels are never
    charged.
- **A deadline per cell (D3, D4).** It is an amount of time the cell may
  stay live, and an action at expiry: `suspend` or `kill`.
  - The action applies to the cell's whole subtree.
  - The clock stops while the cell is suspended or a template.
  - Every expiry is audited.
  - `rhizo-cap` keeps the deadlines with the time passed in.
- **Budgets changed live (D5).** The network budget and the deadline
  join `rhizo policy`, under the rules limits follow today. A change to
  a suspended cell or a template reaches its snapshot, so `rhizo save`
  writes what the tree holds.
- **Snapshot format version 21 (D6).** It records the network budget
  and the time left before the deadline. The upgrade from version 20 is
  one step and adds "no budget, no deadline".
- **Control plane (D7).** It uses an optional trailing record on the
  `limits` request of protocol version 6; `encode_as(5)` refuses it.
  There is no new protocol version.
  - `rhizo run`, `load` and `policy` take `--net-rate`, `--net-conns`,
    `--deadline` and `--on-deadline`.
  - `run` and `load` apply the budget before the cell's egress opens,
    so no byte crosses the card unbudgeted.
- **Benchmarks and security (D8, D10).**
  - The metrics are `net.budget_check_insns` and
    `net.tcp_rtt_budget_us`.
  - The gated switch, system call, loopback and card metrics do not
    move.
  - `docs/security.md`'s row 25 and threat model are updated in the
    last step.

## Out of scope

- Cells changing their descendants' budgets through their kernel
  endpoint. Today a cell sets its children's limits only when it makes
  them, and that stays so; a cell request `limits` would be a later
  change (decision 4 in the design).
- Network caps in module policy entries. Module children share their
  parent's budget (D1).
- Budgets in `rhizo ps`. The `List` reply has no trailing room per row.
- A budget on the whole card, shared by roots, and admission of roots
  against it.
- Deadlines that keep running while a cell is suspended (wall-clock
  deadlines).

## Capabilities

### Modified Capabilities

- `cell-hierarchy`: network budgets carved and shared, deadlines, live
  changes reaching snapshots.
- `networking`: the rate and connection limits on the card's path.
- `snapshots`: format version 21.
- `control-plane`: the `limits` record, the flags, expiry handled and
  audited.
- `benchmarks`: the two metrics.

## Impact

- New files:
  - `crates/rhizo-cap/src/tree/budgets.rs`: network budgets and
    deadlines in the tree.
  - `crates/rhizo-net/src/budget.rs`: buckets and connection counts.
  - `kernel/src/cell/budgets.rs`: sync from the tree to `rhizo-net`,
    deadline pause and resume, the earliest deadline, expiry.
  - `kernel/src/control/budgets.rs`: the `limits` record and expiry in
    the control kernel.
  - `kernel/src/tests/budgets.rs`, one test area.
- Changed, a few lines each:
  - `crates/rhizo-cap/src/tree.rs`: the extras beside the nodes, and
    calls in `add_copies`, `reparent`, `end`, `rekey` and `check`.
  - `crates/rhizo-net/src/lib.rs`: charges in `send`, `recv`,
    `connect_out` and `send_datagram`, and the refill in `poll_wire`.
  - `crates/rhizo-snapshot`: the `budgets` part, version 21, and the
    step from 20.
  - `crates/rhizo-control/src/lib.rs`: the `limits` record.
  - `kernel/src/cell/{tree,snapshot}.rs`: a call each in `sync`,
    suspend and restore.
  - `kernel/src/control.rs`: the expiry check in the run loop's stop
    condition, and the re-record before `save`.
  - `cli`: the flags.
  - `kernel/src/tests.rs`: the new area's line.
- Hotspots:
  - snapshot format version 21, reserved for this change;
  - no edit to `kernel/src/cell/{live,sched,host}.rs` (D9);
  - no new control protocol version;
  - `bench/baseline.json` (new metrics) and `docs/security.md` only in
    task 6, after asking the coordinator.
- No new dependency.
