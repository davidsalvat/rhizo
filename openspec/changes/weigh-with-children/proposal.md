# The scheduler shares by weight as soon as a cell has children

## Why

Cells share the CPUs round robin while that gives each the same, and by weight
otherwise. The spec states the shares by weight. Children come from the host and
from cells, as copies, programs, templates and modules: one rule for all of them
is simpler to state, to test and to keep.

## What changes

- Cells share by weight from the first child on, whoever asks for it and however
  it is made. A child whose shares find no memory is refused, and nothing
  changes.
- Round robin comes back only once nothing has needed weights for a while, not
  with the end of the last child: a cell that has children now and then does not
  have the scheduler learn the tree each time.

No system call, protocol or snapshot format changes.

## Impact

- Spec: `scheduling`.
- Code: `kernel/src/cell/shares.rs`, `kernel/src/cell/tree.rs`.
- `cell.child_spawn_insns` counts the shares of the child too.
