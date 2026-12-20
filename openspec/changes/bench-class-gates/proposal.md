# Gate timings per runner class, and only on known classes

## Why

The timing gate on main (`bench.yml`) passes or fails depending on which
x86_64 runner GitHub assigns, not on the code (issue #121). Over the last
40 benchmark runs on main, seven CPU models served the job. Each model's
timings sit at its own level: against the default baseline, the median
ratio of a class's timings is 0.68 (AMD EPYC 9V45), 0.86 (EPYC 9V74),
0.98 (Xeon 6975P-C) and 1.04 (Xeon Platinum 8573C). Of the 11 failed runs, 10
ran on a class other than the default one (7 of them on EPYC 7763 before
it had baselines), and the other one followed a code change that moved
the density percentiles. Each run of an unknown class was compared
against the default class, and each failure commented on the timing-gate
issue.

The `ci` timing threshold is 100 %, so the gate can catch a regression
that halves the speed, not one of 5 to 10 %. Narrowing it everywhere
would fail on every run of a slower class.

## What Changes

- A run on a class with no baselines records its timings and does not
  gate them. Deterministic metrics, instruction counts and missing metrics
  still gate. The note becomes `unknown runner class: <model>; timings
  recorded, not gated`, and no timing-gate issue is opened for that run's
  timings.
- A known class may also hold learned gates per metric name
  (`class_gates.<env>.<class>.<name>`, a percentage). The gate compares
  the geometric mean, over the VMMs, of the run's values against the
  class's values, and fails when it is worse than that percentage. The
  existing per-key threshold still applies.
- `cargo xtask bench --env ci --learn-class <c> --from r1 ... --from r5`
  learns a class from at least five runs on it: the medians, and gates of
  twice the spread seen over those runs, at least 5 %. It replaces the
  class as a reviewed baseline change.
- `bench/baseline.json` learns the most frequent classes from main's own
  recent runs.

## Impact

- Specs: `benchmarks` (unknown class, failing gate report, new classes,
  learned gates).
- Code: `xtask/src/bench.rs`, `.github/workflows/bench.yml`,
  `bench/README.md`, `bench/baseline.json`.
- No kernel change; no benchmark changes value.
