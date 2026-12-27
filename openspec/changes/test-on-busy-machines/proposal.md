# Proposal

## Why

At least 13 of the 76 CI runs that failed in the last 700 passed later on the
same commit. A busy host stops a VM for tens of milliseconds, and some tests
took that for the kernel's doing. They were found one at a time, each in a
pull request that had nothing to do with them.

## What Changes

- Every night CI runs the in-kernel tests, on 1 and on 4 CPUs, beside more
  busy programs than the machine has CPUs.
- Two tests no longer depend on the host's pauses.
  `rare_bus_locks_cost_a_cell_little` asks the kernel how often it made the
  cell rest; `the_rate_is_held_through_the_card` runs up to five rounds.

## Impact

- Affected specs: `developer-feedback`.
- Affected code: `.github/workflows/ci.yml`, two tests, and a count in the
  test kernel only.
