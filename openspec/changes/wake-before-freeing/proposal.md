# Change: wake-before-freeing

## Why
A cell may wake another just before it ends, with a last word on a channel or
a socket. The other should not depend on the CPU that then frees the first
one's memory, while other CPUs idle.

## What changes
- A cell that an ending cell woke is taken by an idle CPU.

## Impact
- Specs: `scheduling` (one requirement added).
- Code: `kernel/src/cell/sched.rs`.
