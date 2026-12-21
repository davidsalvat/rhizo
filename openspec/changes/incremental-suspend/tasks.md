# Tasks

## 0. Design

- [x] 0.1 Measure the suspend tail before proposing (D1): per-sample parts of suspend on the KVM runner (`compare.yml` run 50720319074 on the diagnostic branch `diag-suspend-tail`) and under TCG
- [x] 0.2 Proposal, design and delta specs; verify `openspec validate incremental-suspend --strict`
- [x] 0.3 The coordinator's decisions on D2, D3, D5, D7 and D8 recorded in the design

## 1. Snapshot crate

- [x] 1.1 `rhizo-snapshot`: capture refers to every page of a cell that ends (frames taken with `try_share`, wipe ranges and full counts copied), a template's capture unchanged (D2); the held size (heap plus frames); verify `cargo test -p rhizo-snapshot` (moved frames, wipe ranges, full count, template capture, export of a snapshot that holds frames alone stands alone); the kernel passes `ending: false` until task 2.1
- [x] 1.2 `restore_page` gives a frame the snapshot alone holds back mapped with its permissions, the record marked given away and not released on drop; shared frames copy-on-write as before, only for a snapshot its caller restores once (`give_back`), and `Frames::adopt` to count a frame given back against the cell's quota (D3, D5); `move_to` needs no change, the kernel's `keep` naming the frames held alone (D6, task 2.1); verify `cargo test -p rhizo-snapshot`

## 2. Kernel

- [x] 2.1 `kernel/src/cell/snapshot.rs`: suspend captures moving frames, its size check counts only the bytes it copies; resume gives frames back (eagerly all of them, lazily on each page's first touch) and charges the cell for frames given back (D3, D5); `Host::moved` keeps frames held alone (D6); `control.rs` reports the held size; verify the in-kernel tests of the new scenarios (8 MiB suspend, write after resume, shared after the suspend (suspend, copy from the snapshot, resume the original, write: the copy does not see it), quota across suspend, moved to another domain, one byte between two suspends, copy of a template suspended) and `cargo xtask ci` on both architectures
- [x] 2.2 `kernel/src/tests/snapshots.rs`: the 8 MiB assertion measured on the held size, plus the heap-part bound (D9); verify `cargo xtask test --only ktest` on both architectures

## 3. Benchmarks

- [ ] 3.1 `cell.suspend_p90_us`, `cell.suspend_diff_us`, `cell.suspend_diff_bytes` and the held `cell.snapshot_bytes` (D8), with baselines and the figures the change moves rebased with their justification, `laptop.memory_bytes` and the density metrics not worse; verify `cargo xtask bench --icount-only --check` on both architectures
- [x] 3.2 `cargo xtask compare`: Rhizo's `suspend_diff_us` and `diff_bytes`, the held `snapshot_bytes`; verify `cargo test -p xtask` (the parser and the table)

## 4. Comparison

- [ ] 4.1 Run the `compare` workflow on the change and update `docs/comparison.md` with the run (its id, commit and runner class; the diff row, the tail, wins and losses); verify the figures are read from the run's artifact
