# A check with nothing to compare fails

## Why

`cargo xtask bench --check` without `--env` looks for the baselines of the
environment `local`. There are none, so it says "nothing to compare" and ends
with success, whatever was measured. A figure 20 % over its baseline passed so.

## What Changes

- `--check` fails when the environment stores no baseline of any figure of the
  run, and says which `--env` to pass. Results are still printed and written.

## Impact

- Specs: `benchmarks`.
- Code: `xtask/src/bench.rs`.
- The manual workflow `bench-dedicated` names an environment without
  baselines. Its first run publishes its results and then fails, until those
  baselines are stored. CI's other workflows name one that has them.
