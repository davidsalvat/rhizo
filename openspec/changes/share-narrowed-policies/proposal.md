# Proposal

## Why

Narrowing the policies of a cell, or moving it below a cell with narrower
ones, gives new policies to the cells of its subtree. Cells that share a
policy each get a narrowed one of their own, where one would do for all.

## What Changes

- A change without memory is refused whole (`ENOMEM`), with nothing
  changed, and audited if a cell asked for it.
- Cells that share a policy share the narrowed one.

## Impact

- Specs: `cell-hierarchy`, `control-plane`.
- Code: `crates/rhizo-cap/src/tree.rs`, `kernel/src/cell/tree/operate.rs`,
  `kernel/src/cell/asks.rs`, `kernel/src/memory.rs`.
- No change to the snapshot format or the control protocol.
