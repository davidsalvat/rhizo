# Proposal

## Why

The queues of a channel take kernel memory only as messages wait, and nobody
asked then. Cells without a memory limit could fill many channels with the
frames set aside for limited cells and those the kernel keeps for itself. The
limited cells were then refused memory they had been promised, and the host
could start no cell. The queues of a creator that ended had the same effect.

## What Changes

- A queue whose room no memory limit counts asks the kernel before it grows, and
  holds what it is given in one step against other CPUs.
- Refused, the message fails with `ENOMEM` and moves nothing. When the kernel
  heap itself was full it read `EINVAL`.
- A copied or loaded cell gets a channel with all its messages or without the
  channel, as when there is no room for one.

A channel of a cell with a memory limit does not ask: its room is counted
there, and another domain must not make its messages fail. The host's channels
do not ask either; what they may hold is bounded by how many the host makes.

## Capabilities

### Modified Capabilities

- `cell-hierarchy`: what a channel's queue does when memory runs out.

## Impact

`rhizo-cap` (the queues), `rhizo-net` (the error), `rhizo-abi` (channels a cell
makes) and `kernel/src/cell`. No format or protocol change. Who pays for the
queues of a creator that ended is not decided here.
