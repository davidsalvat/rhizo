# Proposal

## Why

The holder of a `rhizo scope` socket can suspend and save any cell in its
subtree, and so take its memory out, keys included. Nobody granted that:
every scope has it. The audit log keeps only the cell and the address the
bytes went to, which is `rhizo scope`'s own listener. The `saved` record of
`rhizo save` is written by `rhizo`, so any client that speaks the control
protocol itself goes without it.

## What Changes

- The kernel records every save itself, before its first byte leaves: which
  kind of save, the cell, size, CRC-32C, destination and scope. A save cut
  halfway gets a second record, and one whose record cannot leave the VM is
  refused. The `created` record of a load names the
  file's size and CRC-32C.
- A scoped client saves only if the operator started the scope with
  `rhizo scope N --socket PATH --save`. **BREAKING**: a scope without it
  refuses every save.
- Control protocol 14: the audit kind `saved`, and the scope's rights in
  `scoped`.

## Capabilities

### Modified Capabilities

- `control-plane`: scoped host access and its save right, the kernel's record
  of a save, saved and loaded files in the audit log.

## Impact

`rhizo-control` (`audit.rs`, `Request::Scoped`), `kernel/src/control.rs` and
`control/tree.rs`, `cli` (`scope`, `save`, `load`, the audit log's reader). No
snapshot format change. Code waits for protocols 12 and 13.
