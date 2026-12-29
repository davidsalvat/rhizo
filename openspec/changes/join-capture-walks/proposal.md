# Write a snapshot's records in the walk that chooses its pages

## Why

A suspend walks the cell's page tables three times: to say what memory it
needs, to choose which pages the snapshot refers to, and to write their
records. The last two see the same pages, and most suspends copy none.

## What Changes

- The walk that chooses a page writes its record too. Pages to copy are
  copied afterwards, from the records.
- What a suspend sets aside for its records counts them twice.

The bytes of a snapshot stay the same. The first walk stays apart: what it
counts decides whether the suspend may start.

## Impact

- Specs: `snapshots`.
- Code: `crates/rhizo-snapshot/src/lib.rs`, `kernel/src/cell/snapshot.rs`,
  `kernel/src/cell/snapshot/copy.rs`.
