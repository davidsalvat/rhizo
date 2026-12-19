# Tasks

## 1. Profile

- [x] 1.1 The two scans, who pays them, and what a cell's end does not pay (D0); verify by reading `design.md` against the code at `9bd561b` and by a full scan added to `grant_gone` leaving `cell.crowded_end_insns` of a cell holding only a channel end unchanged

## 2. Indices

- [x] 2.1 `Net`: endpoint sockets sorted by grant, put by `endpoint` with room reserved first, taken by `close` and `grant_gone`; `grant_gone` through them; `Net::check` run after each in test builds (D1); verify `cargo test -p rhizo-net`, every existing test unchanged
- [x] 2.2 Property test `sockets_by_grant_match_a_scan` (D1); verify `cargo test -p rhizo-net sockets_by_grant`, and that it fails with `grant_gone` reading another grant's entries
- [x] 2.3 `rhizo_cap::{under, put, take}` public, with the fast path for the largest entry (D1); verify `cargo test -p rhizo-cap`
- [x] 2.4 `Grants::admits` checks the grants `cells` hold, through the holder index (D2); verify `cargo test -p rhizo-cap`, every existing test unchanged
- [x] 2.5 Property test `admits_matches_a_full_scan` (D2); verify `cargo test -p rhizo-cap admits_matches`, and that it fails with the check reading no grant

## 3. Benchmark

- [x] 3.1 `cell.crowded_end_us` and `cell.crowded_move_us` with their `-icount` twins in `rhizo-crowd` (D3); verify `cargo test -p xtask crowded` and `cargo xtask bench --icount-only` on both architectures, the two counts present
- [x] 3.2 Before and after: main with the benchmark applied against this change, on both architectures, and the server load at 4,000 cells under `--accel icount` (D4); verify `cargo xtask bench --icount-only --check` on both architectures and the figures in `design.md`
- [x] 3.3 `bench/README.md` lists the new metrics; verify `cargo xtask check` (links)

## 4. Checks

- [x] 4.1 Verify `openspec validate grant-gone-index --strict`, `cargo xtask check`, `cargo xtask ci` on both architectures and CI on the pull request (#189, green at `bf83431`)
