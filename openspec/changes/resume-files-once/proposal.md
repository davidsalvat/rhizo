# Hold a resumed cell's file data once

## Why

A snapshot holds a cell's files encoded. A resume decodes them into the
cell's own blocks, and a lazy one keeps the snapshot for its pages, files
included, until the last page came back: the file data is held twice. And a
resume asks for the room of its pages, not of what else it decodes.

## What Changes

- A resume, and a template made from a snapshot, set aside the room of all
  they decode, files, sockets, handles, turns, signals, threads and tree, in
  one step before they decode any of it. Without it they are refused, and
  the snapshot is as it was.
- A suspend and a save set aside the room of what they write the same way.
- A cell that runs before all its pages came back keeps only the pages of
  its snapshot: the rest goes back once it is decoded.

## Impact

- Specs: `snapshots`.
- Code: `kernel/src/cell/snapshot.rs`, `snapshot/{restore,copy}.rs`,
  `changes.rs`, `held.rs`, `views.rs`, `kernel/src/memory.rs`,
  `kernel/src/heap.rs`, `kernel/src/control/snapshots.rs`, `rhizo-snapshot`,
  `rhizo-mm` (a large heap block given back in part).
- A cell given no files, with no socket, handle or signal, makes a few tests
  more. The others walk their encoded files once more, without allocating.
- While memory is full a resume may now be refused although the cell's limit
  holds what it counts: decoding needs both forms at once. Task 5.1 of
  `count-inherited-memory` is about that.
