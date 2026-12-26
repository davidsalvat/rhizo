# Tasks

## 0. Design

- [x] 0.1 Proposal, design and delta specs; verify `openspec validate smaller-diffs --strict`
- [x] 0.2 The coordinator's decisions recorded in the design: two pull requests (D2, then D1), the bound on dense writers, the table frame, which save `KEPT` refers to, bit 52

## 1. Read-only pages (first pull request)

- [x] 1.1 `rhizo-mm`: `KEPT` in `EntryFormat` and `PageFlags` on both architectures, set only by `leaf`, reported clean by the marked walk (D2, D5); verify `cargo test -p rhizo-mm`
- [x] 1.2 `rhizo-snapshot`: `export_tracked` marks read-only pages that are not write-or-execute, and `restore_page` maps them with `KEPT` (D2, D4); verify `cargo test -p rhizo-snapshot`
- [x] 1.3 The hostile scenarios of the design's Tests section but D1's, in the `snapshots` area; verify them on both architectures
- [x] 1.4 The breakdown measured again, `cell.save_diff_bytes` reported in the pull request; `cell.track_fault_insns` and `cell.crowded_*` within their thresholds
  - As run: compare run 51321366084 (main at f67548b, #443 merged). `save_diff_bytes` is 2,120,199 bytes at 16 MiB and 2,121,543 at 128 MiB, down from about 2.7 MiB: the program's read-only pages are gone, leaving the 2 MiB page (D1) and about 23 KiB. The icount gates of #443 passed on both architectures, so `cell.track_fault_insns` and `cell.crowded_*` stayed within their thresholds.

## 2. Large pages (second pull request)

- [x] 2.1 The dense and sparse writers measured on main and with a draft of D1, and `N` chosen; the table in the design
- [x] 2.2 `rhizo-mm`: the split of a clean 2 MiB page on its first write, the table frame charged to the cell, and the bound (D1); verify `cargo test -p rhizo-mm`
- [x] 2.3 Two threads writing the same clean 2 MiB page, and the one-byte scenario, in the `snapshots` area; verify them on both architectures
- [x] 2.4 `cell.save_diff_bytes` re-baselined; `cell.track_fault_insns`, `cell.cow_fault_insns`, `cell.suspend_insns`, `cell.resume_insns` and `cell.crowded_*` within their thresholds; verify `cargo xtask bench --icount-only --check` on both architectures
  - As run: #737 re-baselined `cell.save_diff_bytes` to 39,319 bytes (bench run 51896038400 on main d901c7f; it was 2,120,111 on main before #497, and 38,239 against 2,119,031 on AArch64, measured locally). The icount gates of #497 passed on both architectures (CI on 0625be8).
- [x] 2.5 The coordinator's decision recorded: dense writers joined at the tracked save, not counted on faults (D1, "Dense writers: joined at the save"); the fault-path count and `join` removed
- [x] 2.6 `rhizo-snapshot`: the run rule in `export_tracked` and the joined restore in `restore_page`, eager and lazy; verify `cargo test -p rhizo-snapshot`
- [x] 2.7 The dense and one-word-per-save scenarios in the `snapshots` area; verify them on both architectures
- [x] 2.8 `cell.track_fault_insns` at main's count (334 x86_64, 276 AArch64), `cell.cow_fault_insns` and `cell.fork_insns` too; `cell.suspend_insns`, `cell.save_diff_us` and `cell.save_diff_bytes` before and after, and the dense writer's pause
