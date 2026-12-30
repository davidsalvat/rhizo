# Proposal

## Why

A cell that joins another domain takes copies of its pages. Its files should
follow the same rule.

## What Changes

- A cell that joins another domain takes copies of its files, as of its pages:
  when its parent's end promotes it, and when the host or a cell moves it.
- At an end by parts, and later in a move of a subtree, the copies go in parts.

## Impact

- Specs: `cell-hierarchy`.
- Code: `rhizo-fs` (`leaving.rs`), `rhizo-cell` (`quota.rs`) and
  `kernel/src/cell` (`leaving.rs`, `walks.rs`, `tree.rs`, `publish.rs`).
- Memory: a file that a cell and its fork share counts for both already. They
  hold it twice once one of them is in another domain.
