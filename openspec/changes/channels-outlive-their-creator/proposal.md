# Proposal

## Why

A channel's room (521 KiB, both queues full) counts against the cell that made
it. When that cell ends, all it counted goes back, while other cells may hold
the channel's ends and fill its queues: from then on nobody counts them. A
parent can make short-lived children that open channels, keep the ends, and hold
queues outside its own limit and theirs, up to 32 MiB for each cell that holds
128 ends (issue #742).

## What Changes

- The channels of a cell that ends pass to its parent, whose memory they count
  against, in the same step in which the parent gets the cell's limit back.
- Those of a module pass to its parent's module budget, where its limit goes too.
- Where nobody can count them (the cell was a root, or its parent is a template),
  their queues take no more messages: a send fails with `EPIPE`. What waits is
  still delivered.

- The text of "Revocation" says what is so: a cell revokes what was derived from a
  handle it holds, and the host any handle. That an ancestor revokes what its
  subtree granted was never within reach of a cell. No behaviour changes.

## Capabilities

### Modified Capabilities

- `cell-hierarchy`: what becomes of a channel whose creator ended.
- `cell-modules`: what channels of modules that ended take from the budget.

## Impact

`rhizo-cap` (channels), `rhizo-net` (endpoints), `rhizo-cell` (the meter) and
`kernel/src/cell/{tree,handles}.rs`. No format, protocol or system call changes.
A cell that uses a channel made by a root that ended is refused where it was not.
