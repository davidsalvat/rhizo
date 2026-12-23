# Tasks

- [x] 1.1 Proposal and delta spec; verify with `openspec validate unknown-key-factor --strict`
- [x] 1.2 The per-key factor on unknown classes; verify `cargo test -p xtask unknown`
- [x] 1.3 `cell.snapshot_export_us/<vmm>` baselines from runs before 6f8c791; verify `cargo xtask bench --env ci --check --from <run>` passes the export on every run of a known class before 6f8c791 and fails it on Firecracker on every run from 6f8c791 on
- [x] 1.4 `bench/README.md` describes it; verify `cargo xtask check`
