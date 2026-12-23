# Bound the cells that wait for a parent

## Why

A suspended cell loaded under a parent joins the tree only when it resumes
(design D4 of `scoped-transfers`). Until then no limit of the parent counts
it. `load` asks only that cells may take the file's size at that moment.

A client of `rhizo scope` can so load cells and never resume them:

- their snapshots fill the memory that is not set aside for other cells,
  and then cells without a memory limit, and every new load and suspend,
  are refused;
- each adds a row to the control kernel's table, which nothing bounds.

The limits of the subtree the client was given do not hold it back.

## What Changes

- **Room for what waits (design D1).** A `load` under a parent is refused
  if the cells waiting for that parent, with the new one, pass the children
  the parent may still have, or if their snapshots pass its free memory.
- **A parent that may have no child (D2)** is refused at the load and not
  only at the resume.
- **The same for every ancestor (D1)**, over what waits in its whole
  subtree, against its own limits.
- **The reply says which figure was passed (D4).**
- **Cells that wait for a parent end with it (D5).**
- **Rows of ended cells (D6).** The kernel keeps 1,024 with at most 4 MiB of
  output, and past that the domain with the most loses its oldest. Today it
  keeps every one until it is told to forget it.

## Impact

- Specs: `control-plane` (a new requirement).
- Code: `kernel/src/control.rs`, `kernel/src/control/tree.rs`,
  `kernel/src/cell/tree.rs`, `xtask`.
- No change of the control protocol or of the snapshot format.
- A load as a root is not bounded by this: only the operator can ask for
  one, since a scoped client must name a parent in its subtree.
