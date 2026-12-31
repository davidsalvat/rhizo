# Change: count-turns

## Why
The kernel answers a cell's requests at the cost of the cell
(`count-answers`). The turns a cell sends to a model go through the kernel too:
it frames them, sends them to the broker and brings back the answers.

## What changes
- The time the kernel takes to send a cell's turn and to take its answer counts
  as the cell's.

## Impact
- Specs: `accelerators` (one requirement added).
- Code: `kernel/src/cell/{accel,budgets,transfer}.rs`, `crates/rhizo-net/src/wire.rs`,
  `crates/rhizo-accel/src/cost.rs`.
