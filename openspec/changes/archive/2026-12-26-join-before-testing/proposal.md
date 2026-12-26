# Proposal

## Why

Measured on 26 December 2026, over 10 hours with 76 pull requests merged:

- The CI runners were full (18 or more jobs at once) 91% of the time. A job
  waited up to 53 minutes for one; a full run took 29 minutes at the median
  and 16 with free runners.
- Of 13,800 runner minutes, some 45% went to runs that were cancelled or
  failed: 23% to pull requests whose head moved while CI ran, 11% to runs of
  main stopped by the next merge.
- Of 73 CI runs of main that a merge started and the next one cancelled, none
  gave a result. Neither did 71 of the benchmarks'.

## What changes

- **A draft code pull request runs the quick checks only.** Reviewed pull
  requests are joined on main in a branch `train-<name>`, whose draft pull
  request runs every job once. When it is green each is merged, if main
  then has exactly the tree that was tested.
- **Main is tested every night and by hand**, not at each merge: what a
  merge brings was tested joined to main.
- **A benchmark run of main ends** before the newest merge's starts.
- **The longest jobs are split in two**: the x86_64 tests by `--part`, the
  virtual machine monitors by name.
- `AGENTS.md` says how work is divided and joined.

## Impact

- `.github/workflows/ci.yml`, `.github/workflows/bench.yml`, `AGENTS.md`;
  specs `developer-feedback`, `benchmarks` and
  `architectures`. No test is dropped or weakened.
- A pull request that is not a draft runs every job, as today.
- Risk: one faulty pull request turns its train red. It is taken out and the
  others run again; the logs name the test.
