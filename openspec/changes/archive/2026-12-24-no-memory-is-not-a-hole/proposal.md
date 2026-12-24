# Proposal

## Why

A page of a lazily resumed cell stays in its snapshot until the cell touches
it. When there is no memory to bring it back, the pager answers `false`, as it
does where the cell has no page, and the caller goes on as for a hole:

- `mprotect` maps zeros there and succeeds, and so do a stack that grows and
  write-or-execute memory. The saved page is lost.
- A 2 MiB page that comes back as 4 KiB pages and runs out halfway leaves the
  first ones mapped. It can then never come back, even once memory is free,
  because its addresses are taken.

The second makes the first happen without any race: a cell asks for the
permissions of 2 MiB while memory is short, is refused, asks again later, and
reads zeros. An in-kernel test shows it. It is the cell's own memory, so
nothing leaks, but it is silently wrong.

## What Changes

- The pager answers one of three things: the page is there, there is no page,
  or there is no memory for a page there is. After the last, nothing is mapped
  in its place: a system call fails, and an access is the cell's fault, as any
  access without memory is today.
- A page comes back whole or not at all.

## Capabilities

### Modified Capabilities

- `snapshots`: what a lazily resumed cell sees when memory is short.

## Impact

`rhizo-cell` (`Pager`), `rhizo-snapshot` (`restore_page`), `rhizo-abi` (the
pager's callers), `kernel/src/cell/{live,fault,slice,gang}.rs`. No format or
protocol change.
