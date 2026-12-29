# Design

Wave W12, budgets v2: roadmap items 12.1 (network budget), 12.2
(deadline), 12.3 (live changes recorded in snapshots) and 12.4
(benchmarks and security). The coordinator set these conditions:

- Snapshot format version 21 is this change's. The step comes from
  version 20 (`diff-save`), which comes after 19 (`add-signals`).
- No new control protocol version. Additions are optional trailing
  fields of version 6, which `encode_as(5)` refuses, as #286 and #311
  did. Version 7 belongs to `diff-save`, version 8 to volumes.
- Time is passed in and never read, so `rhizo-cap` stays deterministic.
- Budgets live in `rhizo-cap`, the rate limit in `rhizo-net` on the
  card's path, and the kernel wiring in a new
  `kernel/src/cell/budgets.rs`. No edit to `live.rs`, `sched.rs` or
  `host.rs` beyond one-line hooks named here. D9 names none: none is
  needed.
- The design says what each hot path costs and which metric shows it
  (D8).

## Decisions

Each was decided by the coordinator on #314.

1. **Deadline clock (D3): decided by the coordinator.** It counts live
   time only and stops while the cell is suspended or a template: it is
   deterministic and survives snapshots. A wall-clock deadline lost.
2. **Action by default (D3): decided by the coordinator.**
   `--on-deadline` defaults to `suspend`, so the cell's state is kept;
   `kill` stays an option.
3. **A child with no budget of its own (D1): decided by the
   coordinator.** It shares its nearest budgeted ancestor's budget.
   Giving it none of the card lost.
4. **Who changes budgets live (D5): decided by the coordinator.** Only
   the host and scoped clients, as for limits today. There is no cell
   request `limits` (no kind `0x2b`) in this change.
5. **Where the protocol carries budgets (D7): decided by the
   coordinator.** A trailing record on `limits` only; no new protocol
   version. `rhizo` makes the cell with egress `none`, sets the budget,
   then opens the egress, and kills the cell if any step fails. The
   cell cannot reach the card before its budget is set, and a test
   covers that window (task 3.2).
6. **Audit kind: decided by the coordinator.** `Expired = 33` is
   reserved for this change (main ends at 32).
7. **Connections over budget (D2): decided by the coordinator.**
   `connect` fails with `ENOBUFS`: it names a missing resource, while
   `EAGAIN` would invite a blocking connect to spin. Bytes over the
   rate block, or fail with `EAGAIN`, as on an ordinary full socket.
8. **Both directions (D2): decided by the coordinator.** One bucket per
   direction, at the same rate.
9. **Order of the pull requests (D9): decided by the coordinator.** The
   snapshot task (4) waits for versions 19 and 20 to merge; the others
   go first, tasks 1.1, 1.2 and 1.3 in parallel pull requests or one at
   a time. The `save` fix (task 5.1) is a pull request of its own,
   ahead of everything else, since it fixes a bug on main.
10. **Hotspots in task 6: decided by the coordinator.** The pull request
    that touches `bench/baseline.json` and `docs/security.md` is opened
    only after asking the coordinator.

## D1. The network budget

```rust
/// What a cell may take of the network card: bytes per second each way
/// and TCP connections open at once. `u64::MAX` / `u32::MAX`: no limit.
pub struct NetBudget { pub bps: u64, pub conns: u32 }
```

A node has `net: Option<NetBudget>`. `None` means it has no budget of
its own.

- **Buckets.** A cell's *bucket owner* is the nearest cell, itself or
  an ancestor, whose `net` is `Some`. A cell with no such cell above it
  is unlimited on the card. Every cell charges its owner's bucket. So
  the children a cell spawns, its module children and its forks share
  its budget, with nothing to configure.
- **Carving.** A cell that has a budget takes it from its owner's,
  where its owner is found above it. The owner's own rate is its
  `bps` minus the `bps` of every budgeted cell whose owner it is.
  Connections are carved the same way. A budget that does not fit is
  refused with `Error::Budget` (`EDQUOT`), as limits are today.
  `Limits::left` already keeps "no limit" as it is.
- **Use.** Open connections are not usage the tree checks: they are
  counted per bucket by `rhizo-net` (D2). A connection budget set
  below what is open resets nothing; it refuses new connections until
  enough close. A rate may always go down. So `reparent` and
  `add_copies` keep their signatures.
- **Moves.** Setting or removing a budget moves the carving of the
  cell's budgeted descendants to the cell, or back to its owner. The
  check runs on the result: every owner's carved budgets must fit it.
  `reparent` runs the same check under the new parent. `end` gives
  everything back. What is left of each budget is kept beside it (D11).
- **Copies.** `add_copies` and a live fork give each copy its source's
  `net`. A copy that has its own budget is carved again from the owner,
  and the copies are refused if they do not fit.
- **Promotion.** A cell made a root at a cell's request, or promoted
  when its parent ends, moves budget and creates none, as `release`
  does for limits. It keeps what its subtree took from its owner (its
  own budget, or the budgets carved below it, so a cell that shared
  its owner's keeps none of the card for itself). Every owner above
  loses that for good. A cell made a root at the host's request keeps
  its own budget, or none, and its old owner gets back what it took.
- **Roots.** A root's budget is admitted against nothing. There is no
  card-wide budget (out of scope).

**Alternative that lost.** Giving a child without a budget none of the
card is safer by default. But a parent that took a budget would cut off
the children and modules it makes through its endpoint, which cannot
set budgets (decision 4).

`rhizo-cap` gains `tree/budgets.rs`, a child module of `tree`. It
offers:
- `set_net(id, Option<NetBudget>)`, for the host only (decision 4);
- `net(id)`;
- `owner(id)`;
- `own_net(id)`, a bucket's rate and connections.

**Where the budgets are kept.** A node must stay within a cache line
(64 bytes, asserted: the kernel keeps one per cell, `cell.idle_bytes`),
and it has no room left. So budgets and deadlines live beside the nodes
in `Tree::extras`.
- It is a vector sorted by identifier, holding only the cells that have
  a budget or a deadline.
- A tree without any pays one test per operation: `rekey` on resume and
  copies on fork included.
- `tree.rs` calls into it where a cell is copied, rekeyed, ended or
  promoted, and `check` checks it.
- The kernel keeps its own flag, "a budget was ever set", to skip
  syncing networks entirely.
- `Spec` and `Node` are unchanged, so their literals are untouched.

## D2. Enforcement in `rhizo-net`

A new `budget.rs` keeps, per bucket (keyed by its owner's network
number):

- the rate;
- the depth, `max(rate / 10, 1500)` bytes: 100 ms of traffic, at least
  one frame;
- two token counts, one out and one in;
- the time of the last refill;
- the limit of connections;
- a `starved` bit per direction.

A network charges the nearest bucket at or above its cell. The sockets
keep each network's parent in a sorted table and follow the tree's
changes (D11), keeping the tokens of the buckets that stay.

**Charged, only for sockets through the card:**
- `send` on a `State::Wire` socket writes at most the out tokens, and
  charges the bytes `smoltcp` took. With no tokens it returns `Again`:
  a blocking socket waits, a non-blocking one gets `EAGAIN`.
- `send_datagram` outside: the whole datagram, or `Again`. A datagram
  larger than the depth passes on a full bucket, which then owes the
  rest (tokens below zero, paid by the refill first), so no size is
  refused for good.
- `recv` on a `State::Wire` socket takes at most the in tokens. A peer
  that closed with nothing left is still end of file. Unread bytes stay
  in `smoltcp`, whose window then closes, so the peer slows down.
- UDP `recv` from outside: the whole datagram once the bucket holds a
  frame (no datagram from the card is larger: `smoltcp` reassembles no
  fragments), or `Again`. The datagram stays queued.
- `connect_out` (TCP) with the bucket's connections all open fails with
  `ENOBUFS` (decision 7). The open ones are counted when a connection
  starts, among the sockets of the bucket's networks in `State::Wire`:
  one started counts, one closed, reset or freed does not, with no
  counter to keep right. The scan runs only with a connection limit.
- `poll` hides `OUT`, and `IN` before an end of file, while the bucket
  has no tokens in that direction, so a loop on readiness does not spin.
  A charge that leaves less than a frame marks the direction starved.

Loopback, Unix sockets, channels and the kernel's own network 0 are
never looked at. With no budget anywhere, each charge point costs one
test that the table is empty.

**Refill.** `poll_wire(link, now)` already takes the time. It refills
every bucket by `rate × elapsed`, up to the depth, in `u128`
arithmetic. A starved bucket that now has tokens hands the waiters of
its networks' card sockets to the caller (`drain_woken`), through the
waiting the sockets use today. The delay that `poll_wire` returns is
lowered to the time a starved bucket needs for one frame. The host
already polls the card by that delay (`Host::poll_wire`, at most every
`WIRE_PERIOD_NS`, at least every millisecond while cells wait), so
nothing in the kernel changes for the refill.

**The bound.** Over any interval of length `T` a cell's sockets move
at most `depth + bps × T` bytes through the card in each direction,
plus one frame of `smoltcp`'s own (acknowledgements and
retransmissions are not charged), plus what one datagram larger than
the depth owes.

**Not recorded.** The bucket's tokens are not part of the cell's state:
a resumed, loaded or copied cell's bucket starts full (rule 6 holds:
the budget is recorded, D6; the tokens follow from it and the clock).
Only the host suspends and resumes, so a cell cannot use this to reset
its bucket.

**Alternatives that lost:**
- **Shaping frames in `Phy` on transmit.** Frames of every cell are
  mixed there, and attributing them costs a lookup per frame.
- **Hierarchical buckets charged up the tree.** These cost one charge
  per level per write. Carving keeps it to one bucket per write.

## D3. The deadline

```rust
pub enum OnDeadline { Suspend = 1, Kill = 2 }
enum Clock { At(u64), Left(u64) } // monotonic ns; ns left while paused
```

A node has `deadline: Option<(Clock, OnDeadline)>`.

- **Its clock (decision 1).** It runs while the cell is live and stops
  while it is suspended or a template. Suspending stores `Left(at -
  now)`, resuming stores `At(now + left)`, and snapshots record the time
  left (D6). This is the same rule the interval timer of `add-signals`
  follows (its D11), and it lets an agent that pauses between turns
  keep its budget of time.
  - **Alternative that lost:** a wall-clock deadline. Suspended agents
    would expire while using nothing, and a file has no shared clock to
    carry it to another host.
- **Its reach.** It acts on the cell's subtree:
  - `Suspend` is `suspend --tree` of the cell;
  - `Kill` is `kill --tree` of the cell, and `on_parent_end` applies
    to descendants as it does for `kill --tree` today.

  A descendant's own deadline is independent and may come first. There
  is no carving: a subtree never outlives an ancestor's expiry anyway.
- **At expiry.** The deadline is removed, so a suspended subtree that
  is resumed does not expire again at once. The host may give a new
  one.
- **Copies.** A live fork keeps the same `At`. A template's copies
  start with the template's `Left`. A cell's children made through its
  endpoint start with none.
- **Load.** A file's deadline is a restriction, never authority. The
  loaded cell keeps the time left the file records, or the request's,
  whichever is shorter.
- **API.** `rhizo-cap`:
  - `set_deadline(id, Option<(u64, OnDeadline)>, now, by)`, where the
    `u64` is ns from now;
  - `pause(id, now)` and `resume(id, now)`;
  - `next_deadline()`, a scan of the extras. The kernel caches it in
    `NEXT_DEADLINE` after each change. The cache may be early (a cell
    ended), never late.
  - `take_expired(now) -> Vec<(u32, OnDeadline)>`: the expired cells,
    outermost first; a cell inside an expired subtree is left to its
    ancestor's action.
- **Authority.** The host sets any deadline. A scoped client may only
  make one earlier, or add one; it may not remove one or move it later.
  This is widening, refused as for limits today.

## D4. Expiry

The control kernel acts on expired deadlines in its request loop, which
already owns the table of cells.

- `kernel/src/cell/budgets.rs` keeps `NEXT_DEADLINE: AtomicU64`
  (`u64::MAX` when there is none). It updates it after each tree change
  to a deadline, and exposes:
  - `deadline_due() -> bool`: one relaxed load, and the clock is read
    only when a deadline exists;
  - `Host::expired(now)`: the tree's `take_expired`.
- `kernel/src/control.rs`:
  - adds `|| cell::deadline_due()` to the stop condition of `host.run`;
  - after `server.reap()`, calls `server.expire()` (in
    `control/budgets.rs`). It runs the existing `suspend_tree` and
    `kill_tree` handlers for each expired cell, so the table, the
    replies and the observers see an ordinary suspension or kill, and
    records `Kind::Expired` with the action and the cells it reached.
- **Precision.** The run loop looks every `LOOK_SLOW_NS` (2 ms), or
  every 50 µs while busy, and evaluates the stop condition whenever the
  boot CPU gives up a cell (a slice is `SLICE_NS`, 10 ms). So an expiry
  acts no earlier than its deadline and at most about 12 ms after it.
  The tests check "not before" and "within 50 ms" (TCG margin).
- **Other kernels** (in-kernel tests, benchmarks) call `Host::expired`
  themselves. Nothing runs it behind their back.
- **No hotspot hook.** The boot CPU's wait is already bounded by
  `look_every` in the control kernel.
  - The alternative, bounding `wait_or_poll` in `host.rs` by the next
    deadline (one line beside `approvals_due`), is only needed if a
    kernel without the control loop must expire cells unattended.

## D5. Live changes reach the snapshot

`rhizo policy <id>` already sets limits live, through
`Host::set_tree_limits` and `sync`. This change adds:

- **The new budgets on the same request (D7), with the same rules.**
  - The host sets them anywhere; a scoped client only narrows.
  - The budget comes from the parent, or the owner (D1), as if the old
    one were given back first.
  - A change is refused below what is in use.
  - A live cell's networks are synced at once: once a budget or
    deadline was ever set, every tree change (`tree_mut`, the one place
    they all pass) gives the sockets the whole table of networks and
    their owners' budgets (`Net::set_budgets`, which keeps the tokens of
    the buckets that stay) and the next deadline. A copy, a resume's
    rekey and an ending change networks too, which `sync` (per cell,
    on limits only) does not see.
- **A save writes the current state.** Today `save` of a suspended cell
  exports the snapshot captured at suspension, so limits and policies
  changed since then are lost from the file.
  - Before exporting, the control kernel records the cell's tree
    section (place, policies, limits, budgets, time left) and its quota
    fields from the tree into the held snapshot. `record_tree` and
    `set_quota` exist; the section keeps `ROOM` for an in-place
    rewrite.
  - Templates already record at `template_snapshot`.
  - A test that fails on main first proves the gap: suspend, change the
    memory limit, save, load, and read the limit back.
  - **Alternative that lost:** re-recording on every `limits` and
    `policy` request to a suspended cell. That is more call sites, and
    every one has to remember to do it.

## D6. Snapshot format version 21

The tree section gains a `budgets` part of 24 bytes. It comes after
every part of version 20 and right before the `cpu` part, which stays
last:

```text
budgets  (version 21) network bytes per second u64 (u64::MAX: none),
         connections u32 (u32::MAX: none), deadline action u8 (0 none,
         1 suspend, 2 kill), 3 zero bytes, time left ns u64 (0 with
         action 0)                                        (24 bytes)
```

- **One encoding.**
  - Both network fields at their maximum means no budget of its own
    (D1). An own budget with no limit on either part is the same as
    none, and is written as none.
  - Action 0 with a time left is refused, and so is an action above 2
    or a non-zero padding byte.
  - Time left 0 with an action is valid. It expires at resume, so a
    suspension that raced its deadline still acts.
- **Capture** writes the node's values, with the time left of a paused
  clock (D3).
- **Restore** in the same host takes the node, which `rekey` keeps, and
  resumes its clock. From a file it takes the part as restrictions (D3,
  D5).
- **`ROOM`** grows by 24, so a capture still rewrites the section in
  place.
- **The upgrade from 20** adds the part as "none" (`u64::MAX`,
  `u32::MAX`, 0, 0) and raises the tree length. It is one step, with a
  recorded `version-20.rhz` fixture.
- **`cell.snapshot_bytes`** grows by 24.

## D7. Control protocol and CLI

**The record.** `Request::Limits` becomes:

```rust
Limits { cell: u32, limits: Limits, budgets: Budgets }
pub struct Budgets {
    /// `Some(None)`: no own budget (share the owner's); `None`: unchanged.
    pub net: Option<Option<NetBudget>>,
    /// `Some(None)`: no deadline; `Some(Some((ns from now, action)))`.
    pub deadline: Option<Option<(u64, OnDeadline)>>,
}
```

It is written after `limits` only when something is set, as 24 bytes:

```text
set u8 (1 network, 2 deadline), action u8, 2 zero bytes,
connections u32, bytes per second u64, deadline ns u64
```

- Fields outside `set` are zero.
- Decoding refuses:
  - other bits;
  - padding that is not zero;
  - an action above 2;
  - action 0 with time;
  - a record with `set` 0, which has one encoding: absent.
- `encode_as(5)` returns `Error::Version` when the record is set. A
  `limits` without budgets has the bytes it has today.

**`run` and `load`.** These keep their frames (decision 5). Given
`--net-rate`, `--net-conns`, `--deadline` or `--on-deadline`, `rhizo`:

1. sends `run` or `load` with the placement's egress and ceiling
   `none`, when the network budget is set;
2. sends `limits` with the placement's limits and the budgets;
3. sends `policy` with the egress and ceiling asked for.

So no byte crosses the card before the budget holds. If step 2 or 3 is
refused, `rhizo` kills the cell it made and prints the refusal, unless the
cell ended before: then there is nothing to hold, and its end is shown. A
deadline alone needs only step 2: the cell lives a few hundred
microseconds without it.

**Alternatives that lost:**
- **`run`'s trailing area.** It holds the accelerator grants, then the
  module policy, present when more than one byte is left, then the flags
  byte. A record after the flags would read as a module policy to a
  version-6 decoder. A flag bit announcing a record before the flags
  breaks frames with a module policy and no flags.
- **A new request kind.** It is not a trailing field, and so would ask
  for your decision anyway.

**Flags** (`run`, `load`, `policy`):
- `--net-rate <rate>|none`: bytes per second, `256K`, `10M`;
- `--net-conns <n>|none`;
- `--deadline <time>|none`: `90s`, `10m`;
- `--on-deadline suspend|kill`: default `suspend` (decision 2).

`--net-rate none --net-conns none` removes a cell's own budget.

## D8. Costs and the metrics that show them

| Path | Added | Shown by |
|---|---|---|
| Switch between cells | nothing | `cell.switch_insns`, `cell.switch_domains_insns`: unchanged (gated, +2 %) |
| System call | nothing | `cell.syscall_insns`: unchanged |
| Loopback, Unix, channels | nothing (never looked at) | `cell.loopback_rtt_insns`, `cell.pipe_rtt_insns`, `cell.channel_rtt_insns`: unchanged |
| Card path, no budget anywhere | one test of an empty table, only inside the `State::Wire` arms of `send` and `recv`, the outside branch of `send_datagram` and `connect_out`; never on a loopback arm, so the inlined `send` of the loopback path is unchanged | `cell.loopback_rtt_insns` unchanged; `net.egress_check_insns` unchanged; `net.tcp_rtt_us` (timing, reported) |
| Card path, budgeted | a binary search of the table, a subtraction, a comparison | **new** `net.budget_check_insns` (10,000 charges of a budgeted bucket through `rhizo_net`, `-icount` only, like `net.egress_check_insns`; gated once in the baseline); **new** `net.tcp_rtt_budget_us` next to `net.tcp_rtt_us`, with a budget of 1 GiB/s and 16 connections that never binds |
| Card poll | one loop over buckets, none without budgets | `net.tcp_rtt_us` |
| Suspend, resume | `has_deadlines()`: one load; a tree lookup only when a deadline exists | `cell.suspend_insns`, `cell.resume_insns`: unchanged (x86_64 resume has about 2 % room; the check sits inside the tree access `record_tree` and `rekey` already make) |
| Tree operations | one test of the empty extras | `cell.crowded_fork_insns` and the other crowded counts: unchanged |
| Control loop | one relaxed load per look | `control.fork_us` (timing): unchanged |
| Snapshot bytes | +24 | `cell.snapshot_bytes` in the results: +24, expected |

No metric gets worse. The two new ones go into `bench/baseline.json`
in task 6 (decision 10).

## D9. Files, hooks and pull requests

Hooks outside new files, one call each:

- `kernel/src/cell/handles.rs`, `tree_mut`: `if budgets::any() {
  self.budgets_changed() }`, one relaxed load while no budget or
  deadline was ever set;
- `kernel/src/cell/snapshot.rs`:
  - in suspend, next to `cpu::record`, and in `freeze`:
    `self.pause_deadline(id)`;
  - in `resume_bound` and `spawn_from_template`, once the cell has its
    number: `self.resume_deadline(id)`;
- `kernel/src/control.rs`:
  - the stop condition: `|| cell::deadline_due()`;
  - `server.expire()` after `server.reap()`;
  - `budgets::record_held(..)` before a suspended cell's export;
  - `Request::Limits` passes `budgets`;
- `kernel/src/cell.rs` and `kernel/src/control.rs`: `mod budgets;`;
- `kernel/src/tests.rs`: the area's line.

None is in `live.rs`, `sched.rs` or `host.rs`.

Pull requests, each with its tests:

| Task | PR | Depends on | Files |
|---|---|---|---|
| 1.1 | `rhizo-cap` budgets | — | `crates/rhizo-cap/src/tree/budgets.rs`, `tree.rs`, `tests/budgets.rs` |
| 1.2 | `rhizo-net` buckets | — | `crates/rhizo-net/src/budget.rs`, `lib.rs`, `budget_tests.rs` |
| 1.3 | `limits` record | — | `crates/rhizo-control/src/{lib,tests}.rs` |
| 2.x | kernel wiring and in-kernel tests | 1.1, 1.2 | `kernel/src/cell/budgets.rs`, `tests/budgets.rs`, the hooks |
| 3.x | control kernel and CLI | 1.3, 2.x | `kernel/src/control/budgets.rs`, `control.rs`, `cli/` |
| 4.x | snapshot v21 | 1.1; v19 and v20 merged | `crates/rhizo-snapshot/src/{tree,lib}.rs`, a test file, the fixture |
| 5.1 | save re-records (first: a bug on main) | — | `control.rs`, a test |
| 6.x | metrics, baseline, security | 2.x, 3.x | `kernel/src/cell/bench/`, `bench/`, `docs/security.md` |

Tasks 1.1, 1.2 and 1.3 run in parallel and share no file.

## D10. Security (task 6)

- **Row 25 of the shared-resource inventory** (the network card) goes
  from "accepted" to "bounded per budgeted domain". One domain's cells
  move at most their budget through the card. The card's queues and the
  neighbour cache stay shared.
- **The timing channel through the card** keeps its bandwidth, at most
  the budget. It is listed with the CPU channel.
- **Threat model.** A cell that outlives its run is bounded by a
  deadline. A hostile `limits` record is decoded with every check of
  D7, and fuzzed with the other control frames.
- **The budget is not a secret:** a cell sees its own budget only
  through `EAGAIN` and `ENOBUFS`.

## D11. A change updates only the budgets it touches

**In the tree.**

- Each budget keeps what is left of it beside what is carved from it.
  A part with no limit stays without one. A cell that comes, goes or
  changes its budget changes what is left of one budget: its owner's.
- Setting a cell's first budget needs the sum of those below it. That
  walk stops at the first budget down each branch. If it passes many
  more cells than there are budgets, one pass over the budgets takes its
  place.
- While any cell has a budget, the tree notes each cell that comes or
  goes, and each whose parent, identifier or budget changes
  (`Tree::take_touched`). It notes "all" instead at the first budget,
  past 32 cells, or without memory for the note.

**In the sockets.**

- `Net::follow_budgets` follows the cells noted: each has its parent and
  its bucket set, or is dropped. For "all" it makes one pass over the
  tree, in the order of both tables.
- The table holds each network's parent, not its owner. A budget set
  high up is then one bucket, however many cells are below it, and a
  subtree moved is one row. Nothing here has to go in parts.
- A charge looks for the nearest bucket from its own network up: one
  look for a cell with its own budget, and at most `DEPTH_MAX` steps for
  one that shares its owner's.
- The tree alone says when a budget goes. `drop_network` and
  `rename_network` no longer touch the table: a cell that ended under a
  walk (`tree-in-parts`) keeps its budget over the cells below it until
  its node goes.

**When a new budget holds.** The buckets follow under the sockets' lock,
in the same hold as the change of the tree. No system call finds the new
tree with an old budget. A lowered budget keeps no more tokens than its
new depth.

**The next deadline.** `NEXT_DEADLINE` takes the lesser of itself and
each clock set. It is computed again only when a deadline is due. A
deadline removed, or stopped by a suspend, may leave it early: that
costs one look, never a late action.

**Verified against the whole tree.** Two property tests hold the notes,
and what each network charges, against the walk over the whole tree
after any changes. That walk is in the tests only.

**Alternatives that lost:**

- **A row with each network's owner.** A budget set high up changes the
  row of every cell below. That would have to go in parts, with the old,
  wider budget still charged between them.
- **No table, the tree read at each charge.** The card is polled by the
  host while no tree is lent to the system calls.

## As built

Tasks 2.1 and 2.2:

- **The hook is in `tree_mut`, not in `sync`: decided by the
  coordinator.** Every tree change goes through `tree_mut`, and copies,
  a resume's rekey and endings change networks as well as limits. Once a
  budget or deadline was ever set, the sockets follow each change
  (`Net::follow_budgets`) and `NEXT_DEADLINE` the clocks set (D11).
  Before that, it costs one relaxed load.
- **`ANY` and `NEXT_DEADLINE` are statics: decided by the
  coordinator.** A control kernel has one host. In tests, a stale `true`
  costs work, never correctness.
- **`Net::set_budget` gives one network a bucket with no tree:** the
  benchmarks and the tests of the bucket itself use it.

Tasks 3.1 and 3.2:

- **A scoped client only narrows** (`Tree::narrows`, tested on the host
  with one test per case). It may not ask for:
  - a rate or a number of connections above what the cell charges now
    (its own budget, else its owner's);
  - the removal of its own budget (`Some(None)`, or one without a limit
    on either part);
  - a later deadline;
  - the removal of a deadline.
- **`kill` traded for `suspend` widens: decided by the coordinator.** It
  keeps the cells, so a scoped client may not make that trade either.
- **`limits` with a record is all or nothing.** The limits are set
  first. If the budget or deadline is then refused, the old limits,
  which held, are set back.
- **Budget flags in the CLI.** A part of the budget not given has no
  limit, so `policy` sets the whole own budget, as the record does.
  `fork` refuses the flags, since copies keep their source's budget and
  deadline. `--on-deadline` without a `--deadline` time is refused.
- **The `expired` record** names the cell (its kernel cell and the
  client's number in the detail), the action and the cells it reached.
  A failed action is recorded too.

Tasks 6.1 and 6.2:

- **`Dir`, `Net::tokens` and `Net::charge` are public.**
  `net.budget_check_insns` charges a bucket through them from the
  kernel's benchmarks, as `net.egress_check_insns` does through
  `Net::allows`. Their code is unchanged.
- **`net.tcp_rtt_budget_us` gives the bucket to the sockets directly**
  (`Net::set_budget`), not through `Host::set_budgets`.
  That would set `ANY` for the rest of the boot, so the sockets would
  follow every tree change after it. The counts of the later passes
  (the PMU's, which win under `-icount`) would then move. The card path
  it measures is the same.
- **`cell.snapshot_bytes` +24 comes with task 4.2**, which adds the
  budgets to the snapshot. This pull request leaves it unchanged.
