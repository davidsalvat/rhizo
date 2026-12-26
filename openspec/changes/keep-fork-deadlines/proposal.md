# Keep the deadline of a wait in a fork

## Why

A call that waits on descriptors with a timeout is made again when something
changes, and the kernel keeps its first deadline. A resume keeps it and a
template's copy finds it passed, but the copy of a live cell loses it: its
call starts the whole timeout anew. A copy made 1.5 s into a wait of 2 s
waits 3.5 s in all (issue #723).

## What Changes

- The copies of a live cell take the deadlines its calls keep, at the same
  time as the source's.
- A template's copies still find them passed.

## Impact

- Specs: `fork`.
- Code: `kernel/src/cell/snapshot.rs`. A fork of a cell with no such wait
  makes one test more; one with some copies 16 bytes for each.
