# Design

## D1. What is held

While a copy shares the template's tables these are held whole, also with views
mounted (D1 of `keep-template-directories`). When they are taken apart, each
volume that was the template's alone is held in the same way as the files are:
its tables whole while a copy shares them, then its directories, blocks and
objects one by one. A look lets go of what nobody shares.

A volume that others have too is not held for the template: it stays the one
volume it is, with its other cells.

## D2. Volumes on disk

Held tables may have something open on a volume on disk, which is attached for
as long as something is. When the last view of such a volume ends, the host
looks through what it holds and closes what no cell shares any more, before it
detaches the volume. A volume in memory needs no look: what is held of it goes
with the last copy. So the end of a view of a volume in memory pays one
comparison.

The look is one step for each ended template that still has copies.

## D3. What it costs

A fork pays nothing. The last copy, at its first change of a file on such a
volume, copies the block, as any other copy does, and counts it as before.
