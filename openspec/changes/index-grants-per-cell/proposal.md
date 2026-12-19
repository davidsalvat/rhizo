# Proposal

## Why

Task 2.8a of `add-cell-hierarchy` moved the server load's cell pairs onto
channels, so the grant table holds about 4,000 grants at 10,000 cells
(two endpoint grants per pair). Every host operation on one cell then
paid for all of them (design D5 of `add-cell-hierarchy`, "As built (task
2.8a)"): under TCG at 1,000 and 10,000 cells, `density.fork_us` went
from 49 to 72 µs and from 68 to 115 µs, `density.kill_us` from 40 to 68
µs and from 72 to 125 µs, and `density.suspend_us` rose too. The grant
table found a cell's grants by scanning every slot, and every exposure
check copied and sorted the whole table (design D0). A host operation on
a cell must cost what that cell holds, not what every other cell holds.

## What Changes

- `rhizo_cap::Grants` keeps three sorted indices of `(key, grant)`
  pairs, by holder, by object and by grantor (the host left out): derived
  from the slots, kept by every operation that adds, moves, derives,
  revokes or drops a grant, never recorded (design D1). Every lookup of
  a cell's grants, of the grants on an object and of those a cell made
  goes through them: the end of a cell, a resume's rekey, a fork's
  inheritance, the bounds a new grant is checked against, and the
  exposure check, which reads the flow edges through them instead of
  building its own sorted copy of the table.
- `rhizo_cap::Channels` keeps the channels sorted by owner the same way,
  for the channels a resumed cell made and their room (design D2).
- `Grants::held_by` gives the kernel a cell's grants; suspend, resume
  and fork use it in place of a scan (`kernel/src/cell/held.rs`).
- A new benchmark, `rhizo-crowd`: fork, kill, suspend and resume of a
  cell among 4,000 grants it has nothing to do with, as
  `cell.crowded_{fork,kill,suspend,resume}_us` with their `-icount`
  twins, printed before the language runtimes so the AArch64 job counts
  them (design D3).

Nothing a snapshot records changes: the snapshot format version stays.
No observable behavior changes beyond the time the operations take.

### Out of scope

- `bench/baseline.json` (held by another pull request): the new
  metrics have no baseline yet; the coordinator adds it from this
  change's CI run.
- `Grants::admits` (after a move in the tree) still checks every grant
  for control flowing up, and the kernel's sockets are still scanned
  when a grant with sockets goes (`Net::grant_gone`): neither is on the
  path of the operations measured here (design D4).

## Capabilities

### Modified Capabilities

- `benchmarks`: host operations on a cell among many grants.

## Impact

`crates/rhizo-cap/src/{lib,grants,channels}.rs` and their tests,
`kernel/src/cell/held.rs`, `kernel/src/cell/handles.rs`,
`kernel/src/cell/bench.rs`, `kernel/src/cell/bench/cells.rs`,
`xtask/src/{bench,profile}.rs`, `bench/README.md`. About 28 bytes of
index per grant and 8 per channel.
