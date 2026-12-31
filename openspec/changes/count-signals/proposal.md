# Change: count-signals

## Why
A signal one cell sends another is posted by the host's loop, between slices, as
a cell's requests are answered. Those count as the asker's time
(`count-answers`).

## What changes
- The time the kernel takes to post a cell's signal to another cell counts as the
  sender's.

## Impact
- Specs: `cell-hierarchy` (one requirement added).
- Code: `crates/rhizo-cell/src/signals.rs`, `crates/rhizo-abi/src/{signals,services}.rs`,
  `kernel/src/cell/signals.rs`.
