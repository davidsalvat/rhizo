# A test VM has a limit in all

## Why

The harness ends a test VM only after a time without output, so a hang that
goes on printing never ends. On 26 December 2026 GitHub cut CI jobs at
their 30 minutes for such a VM (jobs 160543891272 and 160552607263). With
several steps at once, a step's output is shown when it ends: that of the
hung VM was lost, and with it the test that hung.

## What Changes

- A VM of the test steps is also ended after 20 times the limit on its
  silence, whatever it prints: 10 minutes by default. It fails as any other
  step, says which limit ended it and shows its console output.
- `cargo xtask run`, `--gdb`, benchmarks, comparisons, profiles and `rhizo up`
  have no such limit.

## Impact

- `xtask/src/vmm.rs`, `xtask/src/lib.rs`; spec `kernel-testing`.
- In the slowest of 32 runs of each CI job, the longest test VM took 6.4
  minutes, and the last one of the jobs cut at 30 minutes started 14.5 minutes
  in: its output is shown before minute 25.
- Left out: showing the output of a step still running. No test VM is left
  running when a job is cut, so there is nothing more to show of them. Host
  tests and the control plane step do not go through this limit.
