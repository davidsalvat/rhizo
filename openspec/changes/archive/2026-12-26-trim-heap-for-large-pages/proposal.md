# Trim the heap when no 2 MiB page is free

## Why

The kernel heap keeps the pages of freed small blocks until a trim. It takes
them one at a time from wherever a frame is left, so when memory is full they
lie in blocks of 2 MiB all over it, and each keeps its block in pieces after
everything around it is free again. Later cells then get 4 KiB pages.

One cell without a limit that fills memory with a file and ends does it: of 73
free blocks of 2 MiB, 4 are left (x86_64, 192 MiB), and they stay lost. The end
of a cell does trim, but misses this twice:

- It looks for a fall from the most live allocations it saw, and it looks only
  when a cell ends: one cell's rise is over by then.
- Under 1 MiB of heap pages it never trims, and 249 pages are enough to break
  50 blocks.

## What Changes

- The end of a cell also trims a heap whose pages doubled since the last trim.
- Whoever asks for a 2 MiB page and finds none trims a heap under 1 MiB and
  asks once more, then takes 4 KiB pages as today. It trims again only once the
  heap's pages grew by an eighth, or as many of its live allocations went.

## Impact

- `crates/rhizo-mm/src/heap.rs`, `kernel/src/heap.rs`, and the three places of
  `kernel/src/cell` that ask for a 2 MiB page. Nothing on the path of a page
  that is found.
