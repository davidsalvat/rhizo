# Tasks

## 1. Spec

- [ ] 1.1 Proposal, design and delta spec; verify with `openspec validate steady-workload-timings --strict`

## 2. Measure

- [ ] 2.1 `runner.mem_latency_ns` (D2) and its annotation; verify `cargo test -p xtask mem_latency` and `cargo xtask check`
- [ ] 2.2 The laptop line's stall figures and their breakdown metrics (D3); verify `cargo test -p xtask laptop_line` and `cargo xtask --arch x86_64 bench --workload laptop` under QEMU
- [ ] 2.3 `bench/README.md` describes both; verify `cargo xtask check`

## 3. Decide

- [ ] 3.1 Ten runs on main per class with the new figures: the tables and correlations of D4 in issue #259; verify the numbers against each run's `bench-results` artifact
- [ ] 3.2 Propose the follow-up change D4 points to
