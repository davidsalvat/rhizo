# Captured output waits for a balloon report

## Why

A report to the balloon device takes up to 64 MiB of free blocks out of the
allocator until the device has read them. Frames for cells wait for them
(`park-idle-cells`, D8). A cell's captured output does not: if too little is
left meanwhile, what the cell prints is dropped at once, although the memory
is back a moment later. `bound-output-together` gives output up for memory
that is really taken, and did not think of this case.

## What changes

A capture that finds no memory while blocks are under report waits for them,
as a cell's frame does and for no longer (`balloon::WAIT_NS`). With no block
under report nothing changes: it is refused at once.

## Impact

`isolation` (one requirement), `grow` in `kernel/src/cell/services.rs`. The
wait is on the path that dropped the output before; a capture that fits does
no more work than it did.
