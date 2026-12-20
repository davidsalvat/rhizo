# Tasks

## 1. Spec and gate

- [x] 1.1 Proposal, design and delta spec; verify with `openspec validate bench-class-gates --strict`
- [x] 1.2 Timings of an unknown class recorded, not gated; the new note (D2); verify `cargo test -p xtask an_unknown_runner_class`
- [x] 1.3 Learned gates per metric name and their validation (D3); verify `cargo test -p xtask class_gate`
- [x] 1.4 `--learn-class` (D4); verify `cargo test -p xtask learn`

## 2. Workflow, docs and baselines

- [x] 2.1 `bench.yml` matches the new note; `bench/README.md` describes unknown classes, learned gates and `--learn-class`; verify `cargo xtask check`
- [x] 2.2 Learn the classes of D5 from main's runs; verify `cargo xtask bench --env ci --check --from <run>` passes on each of those runs and fails on one with a metric made 10 % slower on every VMM
