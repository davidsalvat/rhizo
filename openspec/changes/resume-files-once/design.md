# Design

## D1. One reservation for all that is decoded

`Snapshot::restore_room` says what decoding the sections takes in the
kernel's memory: blocks and records, not their encoded length. It is counted
by the walks that `decode_room` makes of a file, which allocate nothing;
sockets and handles count twice, as they are decoded more than once. The
files' part is noted as the snapshot is taken, which goes through all of them
anyway, and a resume only reads it. It is 0
for a cell with the files every cell starts with, no socket, handle or
signal state, and at most 64 threads.

The kernel sets that aside with `memory::set_aside`, as for a copy: the
check and the reservation are one step under the allocator's lock, the heap
takes its pages out of it, and a guard gives the rest back on every way out.
What a memory limit leaves its cell is part of the room, and so is a little
(64 KiB) of the kernel's reserve for a cell with a limit, so that one at its
limit with a few descriptors still comes back beside a cell that took all it
could; `set_aside` refuses it where the reserve is half gone.

A step inside a restore that sets memory aside of its own (a change to the
cell's files, a view taken from another) does so beside the reservation.

## D2. Every path

| Path | Before it decodes or writes |
|---|---|
| resume, lazy or eager | sets aside what the sections take decoded (D1); eager also looks for its pages, as before: short of them they stay pending |
| resume of a cell moved to another domain | sets aside the snapshot written anew, too; what a limit set aside for the cell is for its pages alone |
| resume of a subtree | each cell as above; the first refused ends it, and those before it stay resumed, as today |
| a template loaded | as an eager resume |
| a bundle loaded | asks for the whole of it, with no other CPU running cells; then each member as an eager resume |
| a file read | sets aside what checking it takes (`decode_room`) |
| handles read for a load's bindings | sets aside what they take |
| suspend | sets aside the pages it copies, their records, and its sections: files, sockets, handles, turns, signals, tree |
| save, tracked save, save with views, each member of a bundle, the bundle | sets aside the file it writes |
| a template's snapshot | sets aside its pages and files, twice, as it asked before |

## D3. What a lazy resume keeps

Pages still pending need the head of the snapshot: its records and page
data. The sections after them end the same buffer. Two ways to let them go:

- A buffer of their own from the start. Every suspend and resume then makes
  one allocation more, and a snapshot read from a file copies its sections
  out of it, so needs room for them once more.
- The buffer shortened in place. The heap learns to give back the last pages
  of a large block, which `realloc` then uses. Only a cell whose resume left
  pages pending shortens anything.

What is shortened is the resumed cell's own snapshot. One that a save still
reads is another, and stays whole.

The second: less code, and nothing for the cells without files. The tree
section stays: a page restored later asks it which ranges a fork wipes. Under
64 KiB of sections are kept until the last page is back: giving them back
takes longer than it is worth. A buffer is never shortened below one page, so that it stays a block of whole pages and
nothing is allocated.
