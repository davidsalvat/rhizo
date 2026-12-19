# Proposal

## Why

Change `index-grants-per-cell` (#184) made a host operation on a cell
cost what that cell holds, not the whole grant table, and left two
scans out of its scope (its design D4):

- `Net::grant_gone` walks every socket of the kernel to find those of a
  grant that goes: every revocation pays it for each grant revoked, and
  the end of a cell for each handle other cells hold on it (design D0).
  Change `fix-density-p99` traced the p99 left at the end of the server
  load to it (its design D3); measured here, the workers' ends do not
  reach it (design D4), so that p99 does not move.
- `Grants::admits`, run after a move in the tree (a re-parenting, a
  promotion, a placement, a narrower policy), checks every grant for
  control flowing up.

## What Changes

- `rhizo_net::Net` keeps the endpoint sockets sorted by grant, the
  `(grant, socket)` pairs of `index-grants-per-cell`'s helpers (design
  D1): added when an endpoint socket is made (room reserved first, the
  call already fails without memory), removed when it closes or its
  grant goes. The helpers become public and gain a fast path for the
  largest entry, which pays for the index where sockets are made. `grant_gone` reads its grant's sockets from them, in the
  order the scan found them. `Net::check` compares them with a scan of
  the sockets; the rhizo-net host tests run it after every operation on
  endpoints, and a new property test drives endpoints, closes, copies and
  revocations at random against it.
- `Grants::admits` checks for control flowing up only the grants the
  cells it is given hold, through the holder index (design D2): only a
  cell whose ancestors changed can newly hold control on an ancestor,
  and every caller passes the subtree whose ancestors changed. A new
  property test checks it refuses every move after which a scan of the
  whole table finds control flowing up.
- Two new benchmarks in `rhizo-crowd`, among its 4,000 grants and 800
  endpoint sockets: the end of a cell holding a channel end
  (`cell.crowded_end_us`) and a move of a child between two parents
  (`cell.crowded_move_us`), with their `-icount` twins (design D3).

Nothing a snapshot records changes: the snapshot format version stays.
`grant_gone`, a revocation and the end of a cell only remove index
entries, so they still never allocate. No observable behavior changes
beyond the time the operations take.

### Out of scope

- `bench/baseline.json` (held by another pull request): the two new
  metrics have no baseline yet.
- `Grants::iter` stays how the control kernel lists every grant
  (`grant_list`), which is a listing of the table.

## Capabilities

### Modified Capabilities

- `benchmarks`: the end of a cell holding a channel end and a move in
  the tree among many grants.

## Impact

`crates/rhizo-net/src/{lib,endpoints,endpoint_tests}.rs`,
`crates/rhizo-cap/src/{lib,grants}.rs` and `src/tests/grants.rs`,
`kernel/src/cell/bench.rs`, `kernel/src/cell/bench/cells.rs`,
`kernel/src/cell/tree.rs` (an attribute), `xtask/src/{bench,profile}.rs`,
`bench/README.md`. 8 bytes of index per endpoint socket.
