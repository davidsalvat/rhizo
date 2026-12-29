# Proposal

## Why

A parked cell takes page tables again as it runs on. When memory cannot hold
them, a cell woken by a signal waits for memory (`keep-ignoring-cells-waiting`).
One woken by its deadline or by a socket is to wait as well.

## What Changes

- A parked cell refused memory for its tables stays parked and tries again,
  whatever woke it (D1).
- Tries take turns: a cell's come 10 ms apart or more, and any two 100 us
  apart (D2).
- The console says how many cells wait for memory (D4).

## Capabilities

### Modified Capabilities

- `snapshots`: parked cells wait for memory for their tables.

## Impact

- The start of a slice of a parked cell, and where it is filed. A cell that is
  not parked, or whose tables fit, runs as before.
