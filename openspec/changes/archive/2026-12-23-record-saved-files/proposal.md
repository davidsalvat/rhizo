# Proposal

## Why

A save writes a cell's memory, keys included, to a file, and a load brings
one back. The audit log has nothing of the first, and of the second only that
a cell was made, not from which file. An operator who finds a copy of a
snapshot cannot tell when it was taken, or of which cell.

## What Changes

- `rhizo save` and `rhizo load` append a record of the host's own to the
  audit log: the cells, the file and its BLAKE2b-512. A save records before
  any of the file is on disk.

## Capabilities

### Modified Capabilities

- `control-plane`: saved and loaded files in the audit log.

## Impact

`rhizo-cli` (`save`, `load`). No protocol or format change.

The record is `rhizo`'s, not the kernel's. Whoever reaches the control socket
without `rhizo` leaves no record of a save or a load. That is any process of
the user who ran `rhizo up`, and root. Such a process can also write to the
log, though a changed line breaks its chain. A record by the kernel of every
save needs a new audit kind, and with it a protocol number; it is left out
here.
