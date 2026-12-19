# Tasks

## 1. Profile

- [x] 1.1 The scans on the paths of fork, kill, suspend and resume, and of every new grant, with their files and lines (D0); verify by reading `design.md` against the code at `88dcd13`

## 2. Indices

- [x] 2.1 `Grants`: sorted pairs by holder, object and grantor, kept by `insert`, `release`, `rehome` and `rekey`, room reserved with the slots; every lookup by holder or object through them; `held_by` for the kernel; the exposure check reading its edges through them (D1); verify `cargo test -p rhizo-cap`, every existing test unchanged, `Grants::check` comparing each index with a scan
- [x] 2.2 `Channels`: sorted pairs by owner for `owned` and `rekey` (D2); verify `cargo test -p rhizo-cap channels`
- [x] 2.3 Property test `indices_match_a_full_scan`: the operations of the grant tests with moves and rekeys, `held_by` and `owned` of every cell against a scan after each; verify `cargo test -p rhizo-cap indices`
- [x] 2.4 The kernel's suspend, resume and fork through `held_by` (`kernel/src/cell/held.rs`); verify `cargo xtask test` on both architectures

## 3. Benchmark

- [x] 3.1 `rhizo-crowd` and `cell.crowded_{fork,kill,suspend,resume}_us` with their `-icount` twins, before the language runtimes and after the loopback figures; the handle flag cleared after it (D3); verify `cargo test -p xtask crowded` and `cargo xtask bench --icount-only` on both architectures, the four counts present
- [x] 3.2 Before and after: the counts of main with the benchmark applied against this change, every other `-icount` figure against main, and the server load at 1,000 and 10,000 cells (D4); verify `cargo xtask bench --icount-only --check` on both architectures and the figures in `design.md`
- [x] 3.3 `bench/README.md` lists the new metrics and where the AArch64 job reads them; verify `cargo xtask check` (links)

## 4. Checks

- [x] 4.1 Verify `openspec validate index-grants-per-cell --strict`, `cargo xtask check`, `cargo xtask ci` on both architectures and CI on the pull request (#184, green at `2416fb4`)
