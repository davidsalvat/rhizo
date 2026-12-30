# Proposal

## Why

A cell with a memory limit counts the memory of its files (`isolation`,
"Quotas are cell state"). Copies share file blocks with their source and with
each other, and a block does not say which cell counts it. So the counts of
a copy cannot follow each block, and `count-inherited-memory` (D7) takes a
block from a template for one from a cell.

## What Changes

- Each block of file data names the account that counts it.
- A copy counts the blocks of its files as it writes them, whenever it got
  its limit. What it only reads counts for its source, or for the host.
- A fork of a cell with a limit goes on counting what its source counts, as
  before.
- What a suspended cell has not counted is noted beside its snapshot, in
  memory only: the snapshot's bytes and its format stay as they are.

## Impact

- Specs: `isolation`.
- Code: `rhizo-fs`; `ftruncate` in `rhizo-abi`; the cell host where files are
  copied, suspended and resumed.
- Memory: 8 bytes in each block's record, which the piece of the heap it
  takes has to spare.
- A cell that nobody copied, and one without a limit, pay nothing more.
