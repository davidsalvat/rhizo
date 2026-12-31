# Proposal

## Why

The host notes beside the snapshot of a copy which blocks of its files the
copy had not counted (D5 of `count-written-blocks`). The note is memory of the
kernel, taken for one cell: it belongs in what a suspend asks for, and in what
the suspended cell counts.

## What Changes

- What a suspend notes of a copy's files takes its room first, with the room
  of the snapshot. A suspend without it is refused and the cell goes on.
- The suspended cell counts the note until it is resumed or ends, past its
  limit if need be: at most 3 frames, for 256 MiB of files.
- A resume is not refused for what the note takes of the limit.

## Impact

- Specs: `snapshots`.
- Code: `rhizo-fs` (`counted.rs`); suspend and resume in the cell host.
- A cell that counts all its files and has no views pays nothing.
