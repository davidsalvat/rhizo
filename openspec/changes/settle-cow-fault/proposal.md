# The copy-on-write fault with its pages in the caches

## Why

`cell.cow_fault_ns` is the first thing its boot measures. It copies pages that
no CPU cache holds, and what that costs moves from boot to boot: on an EPYC
7763 with `microvm` its median of three boots read 228 to 294 ns, and the same
measurement taken again in the same boot 211 to 221.

## What Changes

- `cell.cow_fault_ns` is taken a second time in the same boot, and that is the
  figure. The first one stays in the results as `cell.cow_fault_first_ns`,
  which has no baseline.
- Figures from before do not compare with the new ones. The baselines stay
  until a runner class has five runs of main, and then go down from those.

## Impact

- Specs: `profiling`.
- Code: `kernel/src/cell/bench/profile.rs`, `xtask/src/profile.rs`,
  `bench/README.md`.
