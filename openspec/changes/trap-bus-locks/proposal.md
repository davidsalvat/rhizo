# Proposal

## Why

An atomic operation that is not aligned can lock the bus, which costs far
more than an aligned one. Programs rarely have one, as compilers align what
they make atomic. Some x86_64 CPUs can report each one to the kernel, and ours
does not ask. With the report, its cost is the cell's.

## What Changes

- On those CPUs, each bus lock of a cell traps once, right after it. The
  time of the trap is the cell's own: it counts in its slice and against its
  CPU quota. The cell goes on and sees nothing else.
- The cells of a domain make one bus lock a millisecond between them in the
  long run: past that, their threads rest.
- On every other CPU nothing changes.

## Impact

- Affected specs: `isolation`.
- Affected code: the per-CPU set-up of x86_64 and its answer to a cell's debug
  exception; a new kind of wait of a thread, which no snapshot holds. No system call, switch or page fault of a cell on one CPU does
  more than before.
- AArch64 has no such operation: an atomic off its alignment faults, or stays
  within 16 bytes.
