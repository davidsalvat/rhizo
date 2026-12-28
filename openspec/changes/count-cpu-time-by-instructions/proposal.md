# Proposal

## Why

Three in-kernel checks compare a cell's CPU time with a fixed figure or with
the time that passed. A busy host stops the VM for tens of milliseconds, and
the guest's clock runs on:

- Between two slices, the stop is nobody's CPU time. Beside 40 busy loops, 9
  of 600 windows of 300 ms counted less than the 95 % asked for, with 19 to
  63 ms gone before the first slice.
- Within a slice, the stop is the cell's CPU time. An agent with 50 ms for
  itself used 51 ms beside 4 busy loops, and 0.35 ms on a clock that counts
  instructions.

The kernel charged correctly each time. Such a test says nothing there, and
AGENTS.md asks that a test does not time the host.

## What Changes

- A new step, `ktest-icount`, runs those checks under QEMU's `-icount`, where
  the clock counts instructions and the host decides nothing. No figure
  changes.
- `ktest` and `ktest-smp` keep, on every VMM, what a host cannot change: each
  slice counts, and counts what it used of the cell's quota.

## Capabilities

### Modified Capabilities

- `kernel-testing`: the step `ktest-icount`.

## Impact

`kernel/src/tests.rs`, `kernel/src/tests/{usage,shares,modules}.rs`, `xtask`.
No kernel code outside tests.
