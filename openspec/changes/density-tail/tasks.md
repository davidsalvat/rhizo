# Tasks

## 1. Measure

- [x] 1.1 Why AArch64 never finishes the server load under `-icount` (D2); verify by `-trace 'arm_gt*' -d int` on `qemu-virt` with 10 cells for 1 s, the loop of `arm_gt_recalc ... next tick 0xffffffffffffffff` after the first idle wait, against QEMU 8.2.2's `gt_recalc_timer`, `timerlist_rearm` and `icount_start_warp_timer`
- [x] 1.2 Where the x86_64 tail goes (D0): temporary counters (removed) for the latencies by cause, the time between takes and each trim; verify the figures in `design.md` and that no counter is left (`git diff` holds no `DBG`)

## 2. Fixes

- [x] 2.1 `rhizo_mm::heap::sort` as a radix sort of the list's links (D1); verify `cargo test -p rhizo-mm`, every existing test unchanged
- [x] 2.2 Property test `sort_orders_a_sparse_free_list` (D1); verify `cargo test -p rhizo-mm sort_orders`, and that it fails with the passes capped at two
- [x] 2.3 AArch64: each CPU's physical timer armed, masked, 2^32 s ahead in `irq::init_cpu` (D2); verify `cargo xtask --arch aarch64 bench --workload server --accel icount --cells 4000` finishes on `qemu-virt` (it timed out before), and `cargo xtask --arch aarch64 test`

## 3. Before and after

- [x] 3.1 The server load at 4,000 cells under `--accel icount`, three boots, on x86_64 `qemu-microvm` (main, pre-#181, this change) and AArch64 `qemu-virt` (this change), and the trials of D3 (D4); verify the figures in `design.md`

- [x] 3.2 The 1-CPU `ktest` VM gets 160 MiB, as `ktest-smp` does (D5); verify free frames before `proxy_past_the_ceiling_refused` with temporary output (removed) on main and on this change merged into main, and `cargo xtask --arch x86_64 test --only ktest --vmm qemu-q35` with CPython, Node.js and MicroPython embedded as in CI

## 4. Checks

- [ ] 4.1 Verify `openspec validate density-tail --strict`, `cargo xtask check`, `cargo xtask ci` on both architectures, `cargo xtask bench --icount-only --check` on both architectures, and CI on the pull request
