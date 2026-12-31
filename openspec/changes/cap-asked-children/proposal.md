# Change: cap-asked-children

## Why
Below a cell with a CPU cap, a child that names no cap is refused. A request
cannot name one, so a capped cell that may make children gets none.

## What changes
- A child that names no CPU cap has its parent's.

## Impact
- Specs: `cell-hierarchy` (one requirement added).
- Code: `crates/rhizo-cap/src/tree.rs`, `kernel/src/cell/tree.rs`,
  `kernel/src/cell/tree/operate.rs`.
