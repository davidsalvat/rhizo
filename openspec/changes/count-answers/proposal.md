# Change: count-answers

## Why
A cell asks the kernel for children, channels and handles on its kernel
endpoint, and the kernel answers between slices. How a cell shares the CPUs
is decided by its CPU time: its weight, its cap and its limit.

## What changes
- The time the kernel takes to answer a cell's request counts as the cell's.
- A module's approved `add` counts as the time of the cell that asked for it.

## Impact
- Specs: `cell-hierarchy` (one requirement added).
- Code: `crates/rhizo-sched`, `kernel/src/cell/{asks,budgets,modules,children}.rs`.
