# Proposal

## Why

A parked cell waits with its page tables freed (`park-idle-cells`). A signal it
ignores is to leave it waiting. One that sleeps does wait on; one that waits on
a socket was filed as runnable, and built its tables again for nothing. A
signal it handles is to wait with the cell until its tables fit.

## What Changes

- A signal a parked cell ignores or blocks leaves it waiting for what it waited
  for, parked (D1).
- One it handles is delivered once its tables fit; the cell waits on until then
  (D2).
- One that ends it by its default action ends it by that signal, with its
  tables or without (D3).

## Capabilities

### Modified Capabilities

- `snapshots`: what signals do to a parked cell short of memory.

## Impact

- `rhizo-abi`: which signals end a waiting cell, told from its records.
- The kernel's posting of signals between cells, and the start of a slice of a
  parked cell.
