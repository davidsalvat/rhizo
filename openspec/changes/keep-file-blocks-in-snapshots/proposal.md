# Proposal: keep-file-blocks-in-snapshots

## Why

A suspend writes every byte of a cell's files into its snapshot, and a
resume reads them back into blocks. Three costs follow (task 5.1 of
`count-inherited-memory`):

- Both hold the data twice for a moment. The cell's limit covers it once,
  so a resume beside a full machine is refused although nothing the cell
  holds has grown.
- A suspended cell has data of its own of what it shared with its copies.
- Both take time that grows with the files, for data nobody changed.

Pages had the same costs until `add-shared-snapshots` and
`incremental-suspend`: a snapshot refers to them now.

## What Changes

- The snapshot of a suspended cell refers to the blocks of its files. Its
  other file tables are encoded as today.
- A resume takes those blocks back, and asks for no room for their data.
- What leaves the kernel is unchanged: an exported snapshot holds the data,
  in the same format version.
- The note of which blocks the cell does not count (`count-written-blocks`,
  `suspend-notes-take-room`) goes: a block says itself who counts it.

## Impact

- Specs: `snapshots`.
- Code: `rhizo-fs` (`codec.rs`, `counted.rs`), `rhizo-snapshot` (capture,
  export, `outgoing.rs`, `move_to`), `kernel/src/cell/snapshot*`.
- No format or protocol version changes.
