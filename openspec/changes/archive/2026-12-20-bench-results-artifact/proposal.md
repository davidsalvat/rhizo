# Publish the bench results as a workflow artifact

## Why

The `bench` workflow publishes its full results as annotations: the
compact JSON in numbered pieces of 3,000 bytes, ten per step. GitHub keeps
at most 50 annotations per job, and the results now take 48 pieces. Run
50597540847 on main lost its last pieces and its `bench-runner`
annotation: its results could not be joined into a valid file, so neither
the README tools nor `--learn-class` could use them, and its runner class
was known only from the timing-gate issue. Every new metric brings the
next run closer to losing more.

## What Changes

- The `bench` job uploads `bench-results.json` as the workflow artifact
  `bench-results`, whatever its size, also when the gate fails.
- The `bench-results-N` annotations and their four extra publishing steps
  go. The `bench-medians` and `bench-runner` annotations stay: they are
  one line each and are read at a glance on the run's page.
- The README and baseline flows (AGENTS.md, `bench/README.md`,
  `docs/img/gen.py`) take the artifact instead of joining annotations.
- The AArch64 instruction-count job keeps its `bench-aarch64-results-N`
  annotations (about 5 pieces).

## Impact

- Spec `benchmarks`: requirement "Complete results from CI".
- `.github/workflows/bench.yml`, `AGENTS.md`, `bench/README.md`,
  `docs/img/gen.py`.
- An artifact lasts as long as the repository's retention (90 days by
  default); annotations lasted as long as the run. The README is taken
  from a recent run.
