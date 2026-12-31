# Change: count-ends

## Why
The kernel ends a cell for its parent: it frees what the cell had and applies the
end to the tree. A cell's requests, turns and signals count as its own time
(`count-answers`, `count-turns`, `count-signals`); an end should count too.

## What changes
- The time the kernel takes to end a cell and to free what it had counts as the
  parent's.
- For a subtree that ends with its top, it is the top's parent who pays.
- A cell that ends another's child with a signal no longer pays for that end.

## Impact
- Specs: `cell-hierarchy` (one requirement added).
- Code: `kernel/src/cell/{budgets,host,sched,tree,walks}.rs`.
