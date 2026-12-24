# Proposal

## Why

An x86_64 CPU leaves reset, or `INIT`, with a local descriptor table of
64 KiB at address 0, marked present. The kernel never replaced it. A cell
can map memory from 0x1000 up, so it can write segment descriptors of its
own there and load them. Where the CPU has SMAP, reading such a descriptor
faults and the cell ends; nothing else stopped it. On a CPU without SMAP,
or in a VM that hides it, the cell loads the segment.

## What Changes

- Every CPU loads a null LDTR as it loads its GDT, before any cell runs.
- A new step, `ktest-no-smap`, runs the hostile cell on CPUs without SMAP
  and SMEP, which QEMU hides.

## Capabilities

### Modified Capabilities

- `isolation`: no descriptor table in a cell's memory.

## Impact

`kernel/src/arch/x86_64/cpu.rs` (one instruction as a CPU starts), the
hostile cell `registers`, `xtask`. AArch64 has no such tables. No path that
is measured.
