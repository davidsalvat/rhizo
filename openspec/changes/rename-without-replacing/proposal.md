# Proposal

## Why

`renameat2` answers `EINVAL` to every flag. `RENAME_NOREPLACE` moves a
file only if nothing has the new name, in one step. Without it a program
looks first and renames after, and between the two another cell can take
the name: cells share a live view, and `rename` then replaces what the
other one made. Cells have no other way to put a finished file under a
free name: there is no `link`, and `O_EXCL` gives the name to an empty
file.

Nothing we ship needs it today. The sources of CPython 3.13.18 and the
pinned wheels (numpy, requests, pip) name neither flag; the C and Rust
cells use `rename`. The pinned Node.js was not at hand; the Node.js 22 of
the development host does not import `renameat2`. Of the programs an
agent may bring, `mv` (GNU coreutils 9.4) calls it first for every move.
On `EINVAL` it falls back to `renameat`, after a look for `mv -n`, so it
works today, with the gap above.

## What Changes

- `renameat2` accepts `RENAME_NOREPLACE`: `EEXIST` if the new name is
  taken, and nothing changes; otherwise as `renameat`.
- `RENAME_EXCHANGE`, `RENAME_WHITEOUT` and any other flag stay `EINVAL`.

## Capabilities

### Modified Capabilities

- `linux-abi`: `renameat2` with `RENAME_NOREPLACE`.

## Impact

`rhizo-fs` (`rename` and its way into live views), `rhizo-abi` (the
flag), and the row of `renameat2` in `docs/security.md`. No snapshot or
control protocol change. `rename` and `renameat` answer as before.
