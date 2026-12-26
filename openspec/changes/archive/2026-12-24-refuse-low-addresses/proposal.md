# Proposal

## Why

A null pointer, or a small offset from one, must never point at memory: it is
the most common bad pointer, in a cell's program and in the kernel. Only the
first page was refused to `mmap` and to executables, so a field 4 KiB or more
into a structure at address 0 could be memory a cell placed there.

A snapshot from outside could have even the first page. Its records were
checked against the end of the cell's addresses, not their start; and `brk_start`
and `mmap_next`, from which the kernel maps with no other check, were not
checked at all. A file with either at 0 gave a cell whose next `brk` or `mmap`
mapped address 0.

This opens nothing by itself: the CPU refuses kernel accesses to a cell's pages
(SMAP, PAN). It is a second wall behind that one, and the only one on an x86_64
CPU without SMAP.

## What Changes

- Nothing maps below 64 KiB (`USER_START`): not `mmap` with `MAP_FIXED`, not an
  executable or its interpreter, not a snapshot's pages or write-or-execute
  ranges.
- A snapshot's `brk_start`, `brk` and `mmap_next` are checked when it is loaded.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `isolation`: the lowest addresses of a cell hold nothing.
- `linux-abi`: `MAP_FIXED` is refused below 64 KiB, not below 4 KiB.
- `snapshots`: what a file may place, and the heap and mapping cursor it names.

## Impact

`crates/rhizo-cell` (`USER_START`, the ELF loader, write-or-execute ranges),
`crates/rhizo-abi` (`mmap`) and `crates/rhizo-snapshot` (checks at load). No
format or protocol change. `registers`, the hostile cell that
needed such memory, now asserts that it is refused. A program linked below 64 KiB no longer starts and a
snapshot saved with memory there no longer loads (design D2, D3).
