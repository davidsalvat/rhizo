# Proposal

## Why

A reserved root's whole limit is promised to it, but nothing sets aside what
is left of its module budget: another cell can take it. A module is then made
within the budget and killed at its first page fault, with 0 to 64 frames free
beside the limits (issue #579). Roots are also admitted on memory promised to
another's modules.

## What Changes

- What is left of a module budget is set aside beside the limit of the cell
  that has it, in the same meter, in one step with every change of either.
- A reserved root whose limits only fit in such memory is refused.
- A limit that changes is admitted for what it grows by, so lowering one
  never fails for lack of memory.
- A cell with a module budget cannot be left without limits.

## Capabilities

### Modified Capabilities

- `cell-hierarchy`: reserved roots, with a scenario for a budget not used yet
  and one for limits that change.

## Impact

`rhizo-cell` (`quota.rs`), `rhizo-cap` (`tree.rs`),
`kernel/src/cell/{tree,snapshot}.rs`. No format or protocol change. The limit
the page path checks stays as it is.
