# Hand out frames from a large page on

## Why

The kernel handed out the frames right after its own end first. Where that end
lies within a 2 MiB page depends on the size of the kernel and of the programs
embedded in it. On one class of machines opening an agent took 11 % longer when
only that place changed (`laptop.open_us`, 18 of 18 rounds).

## What changes

- The kernel hands out frames from the first 2 MiB block after its end on. The
  free frames before that block are handed out when no others are left.

The memory a VM has stays the same. No system call, protocol or snapshot format
changes.

## Impact

- Spec: `physical-memory`.
- Code: `crates/rhizo-mm/src/frames.rs`, `kernel/src/memory.rs`.
