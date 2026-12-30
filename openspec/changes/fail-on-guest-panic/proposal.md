# A panic of the guest fails the benchmark

## Why

A step whose guest panics is listed as skipped, like one whose VMM is not
installed. So `cargo xtask bench` ends with success after a panic of the kernel.
With `--check` too, if no other step gave a figure for that VMM, as the gate
then takes it for one that was not run.

## What Changes

- `cargo xtask bench` fails if a guest panicked or took an exception it does
  not handle, with and without `--check`. It names the step, the place and the
  message.
- The other figures are printed and written as before. Neither the baseline nor
  the README is updated from such a run.

## Impact

- Specs: `benchmarks`.
- Code: `xtask/src/bench.rs`.
