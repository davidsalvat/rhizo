# Check the timings of unknown runner classes against the slowest known one

## Why

Since about #330 (run 51203409674 on 6f8c791, 2026-12-23), `cell.suspend_us`
on main went from about 9 µs to 24–208 µs on every VMM, and
`cell.snapshot_export_us` on Firecracker from about 1.3 ms to 16–24 ms.
Of the 14 benchmark runs on main with the regression (to 16eb307), 12 ran
on a runner class with no baselines (AMD EPYC 9V74 and 9V45, Xeon
Platinum 8573C, Xeon 6973P-C): each printed `unknown runner class:
<model>; timings recorded, not gated` and went green. Only the two runs
on a known class (EPYC 7763 and Xeon 6975P-C) failed, hours apart, so
the regression looked like noise of those classes.

Change `bench-class-gates` stopped gating unknown classes because each
class runs at its own speed and was failing against another class's
values. But no class runs several times slower than every known one: a
fault does.

## What Changes

- On an unknown class, each gated timing's name is compared, over its
  VMMs together (the geometric mean of `bench-class-gates`), with the
  slowest value any known class holds for it (the default's or a
  class's, inverted where higher is better), and fails beyond 3 times.
- The note becomes `unknown runner class: <model>; timings checked
  against 3 times the slowest known class`.
- Over the 62 benchmark runs on main with results from 2026-12-20 to
  2026-12-23 (each against the baseline of its own commit), the highest
  ratio of a run before the regression was 1.63 (EPYC 9V45,
  `cell.resume_us`); the lowest of a run with it was 6.31 (EPYC 9V45,
  `cell.suspend_p90_us`). With 3, all 48 earlier runs stay green and all
  12 regressed runs of unknown classes fail.
- No existing gate changes, and `bench/baseline.json` does not change.

## Impact

- Specs: `benchmarks` (unknown runner class, failing gate report).
- Code: `xtask/src/bench.rs`; `bench/README.md`.
- No kernel change; no benchmark changes value.
