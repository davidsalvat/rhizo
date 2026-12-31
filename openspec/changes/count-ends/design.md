# Design: count-ends

## D1. The parent pays
The parent made the cell, or took it in, and gets back what it had. It pays as an
asker does (`count-answers`, D1 and D2): no slice, to its domain and the caps
above it. A root's end is charged to nobody: it has no parent.

- **Freeing.** The CPU that ran the cell last frees its memory, outside the
  scheduler's lock, once its last slice was charged. It hands in how
  long that took beside the cell's record, which moves in eight registers and has
  no room left.
- **The tree.** The boot CPU applies the end inside `Host::costing` of the
  parent, one end at a time, and charges the time to free with it: one charge.
- **Its CPU-time limit.** Both count there as a request's work does.

## D2. Who asked pays once
An end inside other work for a cell, such as its request to kill a child, is left
out of that work's charge, as all nested work is: the parent pays the end, the
asker the rest.

## D3. Subtrees and parts
What ends with a top is the work of the top's parent, whatever the depth: the
cells between end too. An end that goes by parts (`tree-in-parts`) charges each
part so. A cell that a walk promotes is moved for the same end, and counts in it.
A part that goes over cells promoted by two ends counts for the first one's payer.

## D4. Cost
Two readings of the clock and one charge for each end, and the same for each part.
Ends without a parent, and those on round robin, do not take the scheduler's
charge. The counts of a child's end, a crowded end and a crowded kill against
main are written here.
