# Charge a cell for every CPU it runs on

## Why

A cell with several threads runs on several CPUs at once (a gang). Two
limits are then not kept while cells share the CPUs by weight:

- **Caps and weights count one CPU of a gang.** Only the last CPU to
  leave charges its slice (`give_back`, `kernel/src/cell/sched.rs`). A
  subtree capped at 0.25 CPU whose cell spins with four threads on four
  CPUs uses up to four times its cap, for ever. Design D23 of
  `add-cell-hierarchy` chose this ("a gang's slice counts once, not once
  per CPU"), but the spec bounds a subtree's CPU time, not its slices.
- **A cell that ends is not charged its last slice.** `give_back` charges
  only a cell it puts back. A subtree that keeps starting cells which end
  within a slice uses CPU time that no cap or weight sees.

Both let a cell take CPU time from other domains beyond its limits. Both
were found by reading; the tests of tasks 1.1 and 1.2 show them first.

## What Changes

- Each CPU charges its own stint in a gang as it leaves (D1).
- A gang whose cap is used up takes no more CPUs (D2).
- The last slice of a cell that ends is charged (D3).

## Capabilities

### Modified Capabilities

- `cell-hierarchy`: caps and weights count the time of every CPU that
  runs a cell, its last slice included.

## Impact

- Changed: `kernel/src/cell/sched.rs` (a hotspot), `kernel/src/cell/gang.rs`,
  `crates/rhizo-sched` (`Scheduler::held`, `Gangs::next_wake`), in-kernel
  tests in `kernel/src/tests/shares.rs`.
- No snapshot format, control protocol, or dependency change.
- Hosts that share round robin (no weight, cap or child) pay one test
  when a CPU leaves a gang, and one when a CPU looks for a gang to join.
