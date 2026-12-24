# Proposal

## Why

Grants name a live view by a 32-bit number that wraps. Once it repeated, a
grant on a new view would find the volume of an old one still granted, and
give its holder that volume's files (#567). No request of a cell takes a
number: only the host sharing a directory or granting a volume does, so it
takes 2^32 rounds of the host. The refusal has to be there before cells can
share views themselves.

## What Changes

- Past the last number, a directory is not shared and a volume not granted:
  the grant fails as when memory runs out. The views there are stay.

## Capabilities

### Modified Capabilities

- `files`: live view numbers are never used twice.

## Impact

`kernel/src/cell/views.rs` and `volumes.rs`. No path that is measured.
