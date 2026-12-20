# Design

## D1. Evidence (issue #121)

Data: the `bench-results-N` annotations of the 40 latest completed
`bench.yml` runs on main (push and scheduled), joined back into results
files, and their `bench-runner` annotations.

Failures by class:

| Class | Runs | Failed | What failed |
|---|---|---|---|
| intel-xeon-6975p-c (default) | 15 | 1 | density p99s, moved by a code change (391163d) |
| amd-epyc-7763-64-core-processor | 8 | 7 | agent turns, density (an unknown class until #182) |
| amd-epyc-9v74-80-core-processor | 8 | 0 | |
| intel-xeon-platinum-8573c | 3 | 1 | `cell.node_warm_us` on Firecracker |
| amd-epyc-9v45-96-core-processor | 3 | 0 | |
| intel-xeon-6973p-c | 2 | 1 | agent turn on Cloud Hypervisor |
| intel-xeon-platinum-8370c-cpu-2-80ghz | 1 | 1 | resume on Cloud Hypervisor |

So failures follow the class: a CPU model that rarely serves the job is
far from the default baseline on a few metrics, and the 100 % threshold
is all that keeps the rest green.

Level per class: the median, over all timing keys, of a run's value
divided by the default baseline is 1.04 (8573C), 0.98 (6975P-C), 0.86
(9V74) and 0.68 (9V45). One set of absolute values cannot fit them all.

Noise within one class (6975P-C, 228 timing keys, max/min over its
runs, code changes included): 106 keys under 5 %, 35 at 5-10 %, 44 at
10-20 %, 26 at 20-100 %, 17 at 2x or more (the density percentiles that
code changes moved, the timer error, a few Cloud Hypervisor control
paths). Single keys are too noisy for a narrow gate: replaying a gate of
twice each key's spread, learned from the 5 runs before, would have failed
7 of 10 steady runs on 6975P-C.

The geometric mean over the VMMs of one metric name is steadier: the same
replay per metric name failed none of the 8 steady runs on 6975P-C (only
the 2 runs right after the density change), and 16 to 26 of its 55 metric
names got a gate of 8 % or less, tight enough for a 10 % regression.

## D2. Unknown class: record, do not gate timings

Options:

1. Keep gating an unknown class against the default (today): wrong
   whenever the class sits at another level, which is how #121 keeps
   reopening.
2. Gate timings as a ratio to an in-run reference metric: every metric
   would need a reference that scales the same way with the CPU, and the
   data shows classes differ per metric (Cloud Hypervisor paths most), so
   one reference does not fit.
3. Do not gate timings of an unknown class; record them so the class can
   be learned.

Chosen: 3. Code regressions are still caught: deterministic metrics and
instruction counts (`-icount`, also gated on every pull request) do not
depend on the class, and every known-class run gates timings. The 100 %
threshold was all an unknown class got anyway.

## D3. Learned gates per metric name

`class_gates.<env>.<class>.<name> = pct`. For a run on a known class and
each `name` there: take every timing key `name/rhizo/<vmm>` that both the
run and the class hold, the ratio run/class (inverted for metrics where
higher is better), and their geometric mean. Fail when it is more than
`pct` % worse. Names in `ungated` stay ungated. The per-key check against
`thresholds_pct.timing.<env>` stays as it is.

The gate is narrower than today's (100 %) and never wider: this does not
loosen any check (rule 9).

## D4. Learning a class

`cargo xtask bench --env <env> --learn-class <c> --from <run> ...`, each
`--from` a separate run on class `c`, at least five of them:

- `classes.<env>.<c>`: per timing key of the default baseline that every
  run measured, the median over the runs. A key that one of the runs
  already measured beyond the environment's timing threshold over that
  median is left out: it would fail the per-key gate by noise alone (the
  wake-up p99 on Cloud Hypervisor spans 55 to 180 µs over the runs of
  6975P-C), and it keeps today's gate against the default.
- `class_gates.<env>.<c>.<name>`: `ceil(max(5, 2 * (max/min - 1) * 100))`
  over the runs' group ratios against those medians; left out when it is
  not below the environment's timing threshold, and for names in
  `ungated`.

It replaces what the class had: re-learning is how a class follows an
intended change, and the diff of `bench/baseline.json` shows it in
review. `--update-baseline --class` keeps creating a class from one run,
without learned gates.

The check rejects a gate for a name that the class has no timing of, or
one that is not a percentage below the environment's timing threshold.

## D5. Classes learned now

Xeon 6975P-C, the most frequent class, from its 8 runs on main since the
code change that moved the density percentiles (runs 50528039230 to
50584428355). That gives 225 class timings and 52 gates, 28 of them at
9 % or less and 21 at 5 %.

Checked by replay (`cargo xtask bench --env ci --check --from <run>`):

- Learned from the first 5 of those runs, the 3 later runs pass, and a
  copy of the latest run with one metric made 10 % slower on every VMM
  fails on `cell.fork_with_files_us`, `cell.spawn_us`,
  `workload.node_warm_us` and `control.run_us`, and 7 % slower on
  `cell.syscall_ns`.
- Learned from all 8, each of the 8 passes on its timings, and the same
  slowed copies fail, but for `control.run_us` (its gate became 11 %).
- The failed runs of other classes in the window (8573C, 6973P-C, 8370C)
  are unknown classes and pass on their timings.

EPYC 9V74 is not learned: only 4 of its runs measured the current code,
and learning it from 5 runs that included older code failed 2 of 3 later
runs (the wake-up p99s against old medians, numpy against a 7 % gate).
It stays an unknown class until it has 5 runs of one code. EPYC 7763
keeps the values #182 gave it, without learned gates; its latest run on
main passes.
