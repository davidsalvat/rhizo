# Tasks

## 0. Design

- [x] 0.1 Proposal, design and delta specs; verify `openspec validate smaller-diffs --strict`
- [x] 0.2 The coordinator's decisions recorded in the design: two pull requests (D2, then D1), the bound on dense writers, the table frame, which save `KEPT` refers to, bit 52

## 1. Read-only pages (first pull request)

- [ ] 1.1 `rhizo-mm`: `KEPT` in `EntryFormat` and `PageFlags` on both architectures, set only by `leaf`, cleared by `with_clean(.., false)`, reported clean by the marked walk (D2, D5); verify `cargo test -p rhizo-mm`
- [ ] 1.2 `rhizo-snapshot`: `export_tracked` marks read-only pages that are not write-or-execute, and `restore_page` maps them with `KEPT` (D2, D4); verify `cargo test -p rhizo-snapshot`
- [ ] 1.3 The hostile scenarios of the design's Tests section but D1's, in the `snapshots` area; verify them on both architectures
- [ ] 1.4 The breakdown measured again, `cell.save_diff_bytes` reported in the pull request; `cell.track_fault_insns` and `cell.crowded_*` within their thresholds

## 2. Large pages (second pull request)

- [ ] 2.1 The dense and sparse writers measured on main and with a draft of D1, and `N` chosen; the table in the design
- [ ] 2.2 `rhizo-mm`: the split of a clean 2 MiB page on its first write, the table frame charged to the cell, and the bound (D1); verify `cargo test -p rhizo-mm`
- [ ] 2.3 Two threads writing the same clean 2 MiB page, and the one-byte scenario, in the `snapshots` area; verify them on both architectures
- [ ] 2.4 `cell.save_diff_bytes` re-baselined; `cell.track_fault_insns` and `cell.crowded_*` within their thresholds; verify `cargo xtask bench --icount-only --check` on both architectures
