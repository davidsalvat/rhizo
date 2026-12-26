# Count the start of a dynamic program

## Why

No gated metric maps file pages through the page cache: the CPython whose
instructions are counted is a static executable, and
`workload.dynamic_run_us` is a time, measured on main only. A change to the
cache can make every dynamically linked program start slower without a pull
request showing it.

## What Changes

- `workload.dynamic_run_insns`: the instructions of the start that
  `workload.dynamic_run_us` already times, "hello" linked dynamically, from the
  cell's files to its exit, with its file pages kept by a run before.
- The benchmark kernel prints that figure before the language runtimes, where
  the AArch64 count can still reach it.

## Capabilities

### Modified Capabilities

- `benchmarks`: the metrics of dynamic linking.

## Impact

- `kernel/src/cell/bench.rs`, `xtask/src/profile.rs`, `bench/README.md`. The
  baseline gets its key when the file is free.
