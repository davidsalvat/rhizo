# Keep a file page's frame, not the file's old block too

## Why

The kernel keeps the pages of files that cells map, one frame each, once per
domain. With each it also held the 4 KiB block of the file it was filled
from. When the file is written again, nothing counts that block any more and
nothing can read it: each kept page took twice its size (issue #731).

Measured with 8,192 pages kept and the file written again: 32,768 KiB of
frames, and 33,016 KiB more that nobody was charged for. With the file still
holding its blocks, the second figure was 1,840 KiB.

## What Changes

- The page cache holds a page's name, not its bytes: the block goes when the
  last file drops it (design D1).

## Capabilities

### Modified Capabilities

- `isolation`: what a page kept for a domain takes.

## Impact

- `rhizo-fs` (`Page`), `rhizo-abi` (`pages.rs`), and their tests.
- A write to a page of a file that the cache keeps no longer copies the 4 KiB
  first: nothing holds the old bytes but the frame.
- The frames kept are still charged to nobody: that is the change
  `count-kept-file-pages`.
