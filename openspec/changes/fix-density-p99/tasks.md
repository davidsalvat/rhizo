# Tasks

## 1. Cause

- [x] 1.1 Reproduce the regression deterministically: the server load under `--accel icount` at 4,000 cells, main (`be2e5e1`) against `e402e34`; verify the p99s in `design.md` (D0)
- [x] 1.2 Rule out the kernel changes of #181 one at a time (the receive's wake-up, `with_net_noted`, `Grants::inherit`) (D1); verify the p99s of each in `design.md`

## 2. Fix

- [x] 2.1 In-kernel test `a_late_worker_keeps_its_schedule`, failing on main with 8 operations; verify `cargo xtask --arch x86_64 test --only ktest` fails at it
- [x] 2.2 `sleep_until` in the cells' runtime, `colluder` using it; `worker` sleeping until absolute times one period apart (D2); verify `cargo xtask test --only ktest` on both architectures

## 3. Checks

- [x] 3.1 The server load before and after (D3); verify the figures in `design.md`
- [x] 3.2 `bench/README.md`: why the workers keep their schedule; verify `cargo xtask check` (links)
- [x] 3.3 Verify `openspec validate fix-density-p99 --strict`, `cargo xtask check`, `cargo xtask ci` on both architectures, `cargo xtask bench --icount-only --check`, and CI on the pull request (#185, green at `f346d90`)
