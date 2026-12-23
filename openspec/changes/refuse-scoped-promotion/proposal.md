# Refuse promotion in a scoped client's placements

## Why

A socket of `rhizo scope` is limited to a cell's subtree, and the kernel
refuses any request "that moves a cell out of it". It checks `reparent`, but
not a placement that says `on_parent_end = promote`. A scoped client can
start such a cell under a parent of its own and end the parent. The cell then
runs on as a root: outside the subtree, unknown to whoever ends that subtree,
and out of the client's own reach. A fork of a running cell copies the policy
of its source, with the same result.

## What Changes

- The kernel refuses, as `denied`, a scoped `run`, `load` or `fork` whose
  placement asks for promotion, and a scoped `fork` of a running cell that
  has that policy.
- What the operator or a cell with the right decided stays: a client may
  still end a parent whose child they gave the policy, and the child is then
  promoted. No request of the control protocol changes that policy on a cell
  that exists.

## Impact

- Specs: `control-plane` ("Scoped host access").
- Code: `kernel/src/control/tree.rs`, `xtask`.
- No change of the protocol. A client that used `promote` through a scoped
  socket is now refused.
