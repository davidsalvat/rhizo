# Proposal

## Why

`madvise(MADV_WIPEONFORK)` refuses a range that covers part of a 2 MiB page,
because a copy could only wipe such a page whole. It accepts the range once
the page is split into its 4 KiB parts. But a split page does not stay split:
the eighth part a cell copies maps it whole again (`promote`, change
`cow-small-pages`), partly in the range. Then

- a snapshot holds zeros for the whole 2 MiB: the cell comes back from a
  suspend without data it never asked to wipe;
- a fork of the cell, or a copy of its template, is refused.

`mprotect` reaches the same state after a resume: memory made inaccessible
keeps its marks, the resumed cell has no table there, and one 2 MiB page
backs the memory when it is made accessible again.

## What Changes

- A split page stays split when a call changes the wipe ranges inside it.
- Memory backed again gets no 2 MiB page across the edge of a wipe range.
- Should a snapshot meet a large page wiped in part all the same, it zeroes
  that part only.

## Capabilities

### Modified Capabilities

- `fork`: pages wiped in part stay split.
- `snapshots`: a snapshot never loses what a cell did not mark.

## Impact

`rhizo-mm` (`PageTable::keep_split`), `rhizo-abi` (`madvise`, `munmap`,
`mmap`, `mprotect`), `rhizo-snapshot` (`capture`). No format change, and no
instruction on the path of a copy-on-write fault. A cell that marks part of a
2 MiB page keeps that page in 4 KiB parts from then on, even after it takes
the mark off.

Data already lost is not brought back: a snapshot taken by an earlier kernel
holds the zeros. A cell loaded from one still has the large page wiped in
part, so its fork is refused as before.
