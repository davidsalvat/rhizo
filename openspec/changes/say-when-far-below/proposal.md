# Say when a metric is far better than its baseline

## Why

A baseline changes only by hand. Thirteen metrics had come to read under half
of theirs, one of them 1/224: a large loss there would have stayed green, and
nothing said so.

## What Changes

- `cargo xtask bench --check` prints one line for each gated metric that reads
  under half its baseline, or over twice where higher is better. The gate's
  verdict stays the same.
- On an unknown runner class only counts are looked at: its timings differ
  from every baseline by the machine alone.

## Impact

- Specs: `benchmarks`.
- Code: `xtask/src/bench.rs`; `bench/README.md`.
