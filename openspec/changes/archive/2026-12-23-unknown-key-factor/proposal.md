# Check each VMM of an unknown runner class, and gate the snapshot export

## Why

Change `gate-unknown-classes` compares an unknown class's timings with
the slowest known class over the VMMs together. A fault of one VMM hides
in that mean: from 6f8c791 on, `cell.snapshot_export_us` read 12 to 18
times its earlier value on Firecracker alone (1.3 ms to 16–24 ms), and
nothing named it. Nothing could have: `cell.snapshot_export_us` has no
baseline at all, so it was recorded and never gated, on any class.

## What Changes

- On an unknown class, each gated timing key (one VMM) also fails beyond
  6 times the slowest known class's value for it. Over the 48 benchmark
  runs on main before 6f8c791 with results (2026-12-20 to 12-22), each
  against the baseline of its commit, the highest single key read 3.53
  (`cell.suspend_p90_us` on QEMU microvm, a known class) and 2.54 on an
  unknown class (`cell.resume_us`, EPYC 9V45); Firecracker's export read
  about 14 once it has a baseline.
- `cell.snapshot_export_us/<vmm>` gets baselines, from runs before
  6f8c791 only: the default from the 17 runs on `intel-xeon-6975p-c`
  (the default's class), and `amd-epyc-7763-64-core-processor` from its
  14. No existing figure moves; main's gate fails on Firecracker's export
  until the regression is fixed, which is the point.

## Impact

- Specs: `benchmarks` (unknown runner class).
- Code: `xtask/src/bench.rs`; `bench/README.md`; `bench/baseline.json`
  (eight new entries).
- No kernel change.
