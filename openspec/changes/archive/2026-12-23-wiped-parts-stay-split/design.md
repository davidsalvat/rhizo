# Design

## D1. The mark is the count that is there already

The entry for a table that splits a 2 MiB page counts the copies made in it
(change `cow-small-pages`, design D5), in bits the CPU ignores. One value,
`COPIES_FULL`, means "never look again": a page `promote` refused.
`PageTable::keep_split` writes that value, so the fault path needs no check
and does not change. A fork copies the entry with its count, so its page
stays split too. `join` of the change `smaller-diffs` counts in the same bits
and leaves a table with that value alone, so it follows the same rule.

Rejected: `promote` looking at the wipe ranges. `rhizo-mm` does not know
them, and every fault would carry them for a check at the eighth copy.

## D2. Where it is called

A page can only be wiped in part around an edge of the range a call changes.
`madvise` (both ways), `munmap` and `mmap` with `MAP_FIXED` call it at both
ends of their range, before they change anything; the last two only when the
cell has marks. A page still whole needs nothing: these calls refuse to
divide it. If the tables on the way are shared with a fork, they are made the
cell's own first, and without a frame for that the call fails with `ENOMEM`.

The value is not taken back when the mark goes: the page stays in 4 KiB
parts, which costs a table and TLB reach, never correctness.

## D3. Memory backed again

`mprotect` backs inaccessible memory in pieces, with a 2 MiB page where no
table is left. The table of a split page outlives its parts, but not a
suspend, while the marks do. A piece now also ends where a wipe range starts
or ends, so no 2 MiB page is mapped across that edge.

## D4. `capture`

It zeroes the part of a large page that is in a range, and reads the rest.
Only pages of the ranges that are large come here.
