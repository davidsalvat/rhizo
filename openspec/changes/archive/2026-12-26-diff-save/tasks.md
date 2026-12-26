# Tasks

## 0. Design

- [x] 0.1 Proposal, design and delta specs; verify `openspec validate diff-save --strict`
- [x] 0.2 The coordinator's decisions on D1, D3 and the protocol version (D5) recorded in the design

## 1. Libraries

- [x] 1.1 `rhizo-mm`: the clean mark in `EntryFormat` on both architectures and the write-fault decision (clean: writable in place; clean and copy-on-write: copy, not clean); verify `cargo test -p rhizo-mm`
- [x] 1.2 `rhizo-snapshot`: format version 19 (export id and base id in the tree section, the step from 18), the clean flag in records kept by capture and restore, export writing clean pages as base records with the flag cleared; verify `cargo test -p rhizo-snapshot`
- [x] 1.3 `rhizo-control`: `save`'s flags and base id, the export id in its reply, the previous version without them (`encode_as(6)` returns `Error::Version` when one is set); verify `cargo test -p rhizo-control`

## 2. Kernel

- [x] 2.1 Tracked save, the clean-page fault, diff save and its refusal (D1, D2); verify the in-kernel tests of the new `snapshots` scenarios and `cargo xtask ci` on both architectures

## 3. Control plane

- [x] 3.1 `rhizo save --track` and `--since`, `rhizo load` rebuilding a chain of diffs on the host (D3); verify `cargo test -p rhizo-cli` and the `control` test step's new scenarios

## 4. Benchmarks and comparison

- [x] 4.1 `cell.save_diff_bytes`, `cell.save_diff_us`, `cell.track_fault_insns` with baselines, existing metrics not worse (D6); verify `cargo xtask bench --icount-only --check` on both architectures
  - As run: `cell.save_diff_bytes` in the baseline since #737 (39,319 bytes), `cell.save_diff_us` on the four VMMs since #673, `cell.track_fault_insns` on both `-icount` environments; the icount gates of each passed on both architectures.
- [x] 4.2 The diff-on-disk column in `cargo xtask compare` and `docs/comparison.md` from a `compare` run; verify the figures are read from the run's artifact
