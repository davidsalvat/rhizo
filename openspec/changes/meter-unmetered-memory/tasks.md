# Tasks

## 1. Measure

- [x] 1.1 Hostile modes `pipes` and `cache` of the `hog` cell, and the in-kernel tests `pipes_count` and `kept_file_pages_count` (area `quotas`); verify that each fails on main with the figures of design D0 (`cargo xtask --arch x86_64 test --only ktest`, one at a time)

## 2. Fixes

- [x] 2.1 Copy-on-write copies: measure charging them to the writer (D1); verify it stops the fork of D0, and record in D1 why it is not kept (`differential_colluders` on `ktest-smp`)
- [x] 2.2 Pipes counted at `PIPE_BYTES` from `pipe2` to their last end, `ENOMEM` past the limit (D2); verify `cargo test -p rhizo-fs pipes_are_counted` and `cargo test -p rhizo-abi pipes_are_metered`, and `pipes_count` passes
- [x] 2.3 The page cache keeps a page while a cell maps it, and a frame it filled never credits a cell (D3); verify `cargo test -p rhizo-abi a_full_cache_drops_pages_nobody_can_map`, and `kept_file_pages_count` passes

## 3. Both architectures

- [x] 3.1 Verify `cargo xtask test` on AArch64 and x86_64, and every kernel clippy feature set on both

## 4. Cost and checks

- [x] 4.1 `cargo xtask bench --icount-only` on both architectures, on main and on this change: `cell.cow_fault_insns`, `cell.fork_insns`, `cell.fork_touch_insns`, `cell.pipe_rtt_insns`, `cell.spawn_insns` and `cell.syscall_insns` within noise (D4); verify the figures recorded in `design.md`
- [ ] 4.2 Verify `openspec validate meter-unmetered-memory --strict`, `cargo xtask check`, `cargo xtask ci` on both architectures, and CI on the pull request
