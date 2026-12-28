# Design

## D1. The gate judges the stored results

Every finished run keeps `bench-results`. `xtask bench --from <it> --check`
judges it as the gate did, by the baseline of the red run's commit, so the
script repeats none of the gate's rules, and a baseline that changed in
between does not end a range.

## D2. Where it runs

In a job of its own, `range`, only after a red gate on main, with read
access to actions: the benchmarks take 26 of the 30 minutes of theirs. The
`report` job still has the only write access and runs
no code from the repository; it gets the text as an output. When the job
failed before the gate, or on a metric not measured, or `range` itself failed, the issue lists the
commits since the last green run, as before.

## D3. A range is where a limit was crossed

Not always where the loss came from. `cell.spawn_us` went over on ed7686b,
two merges after a run within the limit; the barrier that cost it 32 %
(#557) had come before both. So the class's own values are shown, five runs
before the range included, and the text says what a step before it means.

## D4. Tried on stored runs

- Run 51213061853 (`cell.suspend_p90_us`, 7763): 11 merges, and #330, to
  which that loss was traced, is one of them. The value goes from 12.4 to
  48.7 us.
- Run 51939622524 (`cell.spawn_us`, 6975P-C): the case of D3.
