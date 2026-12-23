# Bound what all cells print together

## Why

The kernel captures at most 1 MiB of each cell's output, in memory no
meter counts. Nothing bounds the output of all cells together. Beside a
cell that took all the memory it could, 24 cells that print 1 MiB each and
stay leave the kernel under 1 MiB of the 8 MiB it keeps for itself (a
192 MiB VM). The next larger allocation that cannot fail, such as a table
that grows, then ends the kernel. No limit has to be raised for it.

## What changes

- Output past a cell's first 4 KiB is captured only while half the
  kernel's reserve stays free, and the first 4 KiB only while a quarter
  does. What is set aside for reserved domains is not used for it.
- Output that does not fit is dropped as output past 1 MiB is today: the
  cell's call succeeds, and nothing marks the loss. Telling the host of
  both losses needs the control protocol: issue #503.

## Who loses output

Only cells that print while cells hold all the memory they may take. A few
loud cells can then use up the half, and other cells keep only their first
4 KiB. That is worse for those cells than a counted output would be, and
better than the end of the kernel, which loses every cell. The quarter
between the two bounds is 2 MiB: 4 KiB each for 512 cells.

Counting output against the cell's memory limit would bound it per domain,
but the output outlives the cell and the host decides when it is read. It
is left out.

## Impact

`isolation` (one new requirement), `kernel/src/cell/services.rs`, one function
in `kernel/src/memory.rs`. Nothing changes while memory is free. The check
runs only when a capture grows, not on each write.
