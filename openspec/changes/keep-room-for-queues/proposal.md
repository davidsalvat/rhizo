# Proposal

## Why

A pipe or a socket counts in full against its cell's memory limit when it is
made, and the kernel takes that memory only as its queue fills. Queues ask for
their memory before they grow, and may be refused; those a limit counts find it
set aside.

## What Changes

- What a cell with a memory limit counts for its queues stays set aside for as
  long as it has them.
- A queue of a cell without a limit asks for its memory before it grows, as the
  queues of channels do, and may be refused.
- Growth can fail for every queue. Refused, a write moves nothing, or ends with
  the count of what went in: `ENOBUFS` on a socket, `ENOMEM` on a pipe.
- The input another cell sends waits while there is no memory for it. It was
  dropped and its sender cut off.

## Capabilities

### Modified Capabilities

- `isolation`: what a cell's queues count and take.

## Impact

`rhizo-cell` (the meter and the reserve), `rhizo-fs` (pipes), `rhizo-net` (loopback
queues), `rhizo-abi` (what calls count and ask) and `kernel/src`. No format or
protocol change. Cells without a limit find less free memory beside cells with
many open sockets (design D2).
