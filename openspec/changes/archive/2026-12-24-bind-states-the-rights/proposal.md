# Proposal

## Why

`rhizo load FILE --bind tools=3` gives the loaded cell a handle on cell 3 with
the rights the file records under `tools`. The file is untrusted: whoever wrote
it chose them. A file that records `control,input,signal` gets all three, and
the operator learns it only afterwards, from `rhizo grants` or the audit log.
`--bind-accel` already does it right: the host states the terms.

## What Changes

- **BREAKING** `--bind <label>=<id>[:<rights>]`: the operator writes the
  rights, and the cell gets those of them the file also records.
- Without rights it gets `observe` at most. `rhizo load` prints what the file
  asked for and what it got.
- If that leaves no right, the load is refused, naming both.
- Protocol 14, shared with `record-saves-in-the-kernel`: each binding of a
  load carries its rights.

## Capabilities

### Modified Capabilities

- `snapshots`: the rights of a handle bound at load.

## Impact

`crates/rhizo-control` (the load request), `kernel/src/cell/held.rs`,
`kernel/src/control.rs`, `kernel/src/control/grants.rs`,
`cli/src/{args,main}.rs`, `docs/cell-hierarchy.md`. The design lists every
`--bind` of the repository that changes.
