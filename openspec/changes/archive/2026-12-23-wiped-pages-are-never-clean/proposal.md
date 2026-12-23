# Proposal

## Why

A page marked `MADV_WIPEONFORK` reads as zero in every copy of its cell, a
loaded snapshot included. A diff save breaks that. When the page was saved
with tracking first and marked afterwards without being written, it still
carries the clean mark of that save. The diff then says "same as the base",
and the base holds the page as it was before the mark: the load gives the
copy the contents the cell asked to keep from it (a random generator's
state, a key). A whole save of the same snapshot holds zeros.

## What Changes

- `capture` never records a page of a wipe range as clean, so a diff holds
  it, as zeros.
- Nothing changes for a cell never saved with tracking, nor in the format.

## Capabilities

### Modified Capabilities

- `snapshots`: a page of a wipe range is in every diff, as zeros.

## Impact

One condition in `rhizo-snapshot`'s `capture`, asked only of pages that
carry the clean mark. The diffs of a cell with wipe ranges grow by the pages
of those ranges it did not write, usually one page or two.

Diffs already saved are not repaired. One taken by an earlier kernel after a
cell marked a page still loads the old contents; save the cell whole again.
