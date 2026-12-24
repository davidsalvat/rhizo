# Leave a record of every refusal

## Why

- **A refused request on the kernel endpoint leaves no record.** Only a refused
  `add`, and a promotion that meets a limit, are recorded. An agent can try every
  right it lacks unseen.
- **A cell can hide where it tried to go.** Its denials of one second fold into
  one count, with the first destination only. One harmless attempt first, and the
  others show as a number.
- **Cells together defeat the folding.** Eight cells fold at a time. With nine,
  every denial pushes a fold out and takes a record, and they fill the ring that
  the host's own actions need too.

## What Changes

- A request refused for lack of a right or of authority is a `tree-denied` record
  that names the request.
- The first four different denials of a cell in a second are recorded at once,
  each with its own count. The others are counted together, and their record
  names the last.
- 64 folds instead of 8, and denials take at most half of the ring.

## Out of scope

- Records for what succeeds: a grant or child a cell made for itself.
- A limit on the size of the log on the host's disk.
- `Ended` records and cell numbers of children made by `spawn` (E13).

## Impact

- Specs: `networking` (denials audited), `control-plane`.
- Code: `rhizo-control` (`audit.rs`, `cell.rs`), `kernel/src/cell/asks.rs`.
- The control protocol does not change: no new kind of record or field.
