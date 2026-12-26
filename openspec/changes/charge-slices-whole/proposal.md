# Proposal

## Why

A cell can use several times the CPU time its quota allows by making its
slices as short as it can (issue #662). The quota starts counting some way
into a slice and stops before the slice is over, and putting the cell back
and taking the next one is not counted at all. For a cell that runs its code
for 10 ms this is nothing; for one whose slice is a single look at a timer it
is most of the work.

Measured with KVM, 4 CPUs, four such cells next to four that spin: the quota
counts 23 to 44 % of what such a cell makes the kernel do, on three
machines. The scheduler's account, behind CPU caps and weights, starts and
ends in better places but misses what is between slices too.

## What Changes

- A cell's quota counts its slice from when the CPU took the cell, as the
  scheduler does.
- A slice starts where the last one counted on that CPU ended, at most 20 us
  before the cell was taken: what lies between two slices counts for the
  cell that comes in, for its quota and for its domain's share alike.

**What a user can notice:** a cell with a CPU quota and very short slices
reaches the quota sooner. A cell that computes is charged less than 0.1 %
more.

## Impact

- Specs: `isolation`.
- Code: `kernel/src/cell/{sched,slice,gang,shares,host,live}.rs`,
  `crates/rhizo-sched`.
