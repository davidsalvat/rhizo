# Tasks

## 0. Design

- [ ] 0.1 Proposal, design and delta specs; verify `openspec validate smaller-diffs --strict`
- [ ] 0.2 The coordinator's decisions on D1 to D4 recorded in the design

## 1. Libraries

- [ ] 1.1 `rhizo-mm`: `KEPT` in `EntryFormat` on both architectures, cleared by `with_clean(.., false)`, reported by the marked walk; the split of a clean 2 MiB page on its first write (D1, D2, D3); verify `cargo test -p rhizo-mm`
- [ ] 1.2 `rhizo-snapshot`: `export_tracked` marks read-only pages that are not write-or-execute, and `restore_page` maps them with `KEPT` (D2, D4); verify `cargo test -p rhizo-snapshot`

## 2. Kernel

- [ ] 2.1 The hostile scenarios of the design's Tests section in the `snapshots` area; verify them on both architectures

## 3. Benchmarks

- [ ] 3.1 `cell.save_diff_bytes` re-baselined; `cell.track_fault_insns` and `cell.crowded_*` within their thresholds; verify `cargo xtask bench --icount-only --check` on both architectures
