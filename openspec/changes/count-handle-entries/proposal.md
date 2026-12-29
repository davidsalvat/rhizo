# Count the entries of `/run/rhizo`

## Why

The specs say that the names in a cell's files count against its memory. The
entries of `/run/rhizo` are such names, and so are those of the views mounted
in a cell, but the kernel makes them, outside the calls that count.

## What Changes

- The entries of `/run/rhizo` count against the memory of the cell that has
  them, as a name the cell makes does. So do the names of views mounted in it.
- What a cell asks for and its limit has no room for is refused, with nothing
  left of it.
- What the host puts there counts and is never refused for the cell's limit.

## Capabilities

### Modified Capabilities

- `cell-hierarchy`: what the entries of `/run/rhizo` count.

## Impact

- `kernel/src/cell/{changes,children,asks,modules,views}.rs`,
  `crates/rhizo-fs`.
- A cell that keeps the entries of children that ended has less of its limit
  left; it gets it back by unlinking them, as it can today.
