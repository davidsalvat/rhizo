# Proposal

## Why

`0x0000_7f00_0000_0000` to `0x0000_7f80_0000_0000` holds the model KV of a
suspended cell, in its snapshot only: a cell never runs with anything there.
`mmap` and the ELF loader hold to that. A resume drops the range's pages only
from a snapshot with handles, since the kernel puts pages there only for model
sessions. A file is not the kernel's: one without handles can hold pages in the
range, and the cell then runs with them.

It reaches nothing of another cell, as the kernel uses only the addresses it
mapped itself. The cell harms itself: once it has a model session, its next
suspend cannot save the session's KV, whose place is taken, and the prompt is
computed again.

## What Changes

- Every snapshot loaded from bytes loses its pages in the range before the cell
  exists, with handles or without: they are not mapped, eagerly or lazily, and
  not counted, neither in the cell's memory nor in what an eager load asks for.
- A resume of a cell suspended by this kernel does what it did.

## Capabilities

### Modified Capabilities

- `snapshots`: what a loaded file can place in the KV range.

## Impact

`kernel/src/cell/snapshot.rs` (`restore`). No format or protocol change: a file
that holds such pages, as one with a model session does, still loads.
