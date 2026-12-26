# Design

## D1: On a miss, not on every end of a cell

Lowering the 1 MiB of `trim_if_due` would make short-lived cells pay for sorting
free lists they are about to use again. A miss is the moment the pages are in
somebody's way, and it is rare: the check is in a cold function behind the
`None` of the allocation.

## D2: What a trim on a miss can cost

It looks at a heap below 256 pages only, so at most 255 pages go back and at
most 65,280 blocks are sorted (all of the 16-byte class). That worst case takes
1.9 ms on the development host, with the heap's lock held.

A cell that misses again and again does not pay it each time. A trim happens
only after the heap grew by an eighth of its pages, or an eighth of its live
allocations (at least 16) went; otherwise a miss costs a few comparisons. Up to
that much can stay idle and in the way.

Measured on the heap alone, with 100 to 200 pages kept by one 16-byte block
each, their other blocks free, and 20 to 140 blocks of 2 KiB taken and freed
over and over with a miss after each step: at most one trim every 28 misses, and
at most 15 us a miss on average.

## D3: Lock order

The heap takes the frame allocator's lock under its own, as on every refill.
The trim runs with neither held: `trimmed_for` is called after the allocation
returned, takes the heap's lock, gives it back, and only then asks for the page
again. The locks its callers may hold (a cell's, the images') are held around
ordinary kernel allocations too, so they already come before the heap's. Nothing
under the heap's lock asks for a cell's page, so a trim cannot wait for itself,
nor two CPUs for each other.

## D4: The end of a cell

`trim_if_due` counts live allocations only when it is called, to keep
allocating free of it. Pages are counted at each refill already and never fall
between trims, so "doubled since the last trim" sees a rise that is over. Each
trim is then paid for by at least as many refills as half the pages it sorts.
