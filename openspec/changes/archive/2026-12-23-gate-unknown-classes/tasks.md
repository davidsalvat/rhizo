# Tasks

## 1. Spec and gate

- [x] 1.1 Proposal, design and delta spec; verify with `openspec validate gate-unknown-classes --strict`
- [x] 1.2 The check of unknown classes against the slowest known one (D1–D3) and its note; verify `cargo test -p xtask unknown`
- [x] 1.3 `bench/README.md` describes it; verify `cargo xtask check`
- [x] 1.4 Replay main's runs: verify `cargo xtask bench --env ci --check --from <run>`, with the baseline of the run's commit, passes the new check on each run before 6f8c791 and fails it on each run of an unknown class from 6f8c791 on
