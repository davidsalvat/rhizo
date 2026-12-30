# Tasks

Starts after #507 and task 3.2 of `park-idle-cells` (D3 needs its harness).

## 1. Measures

- [x] 1.1 The counters `balloon.reported_blocks` and `balloon.again_blocks` in the `rhizo-balloon` line, shown by `cargo xtask bench`, not gated (D2); verify a host test of the bitmap's count in `rhizo-mm`, and that a bench run on main prints them (bench run 51537708284 on main, all four VMMs)
- [x] 1.2 `density.busy_backed_bytes` (D3); verify `cargo xtask bench` prints it per VMM that offers page reporting (bench run 51537708284 on main, all four VMMs)
- [x] 1.3 At least 3 bench runs each of A, B and C on `intel-xeon-6975p-c` (one with the counters is enough for them), and the choice with its figures written in the design, B unless it costs more than A in the gated timings (D1); verify the figures are in `design.md` before 2.1

## 2. The choice

- [ ] 2.1 A: `report_if_due` and its call in `sched::end` removed; or B: a period of the running path ends only after `QUIET_NS`, the time passed in (rule 2) (D1); verify the in-kernel tests of `park-idle-cells` (`blocks_freed_before_quiet_are_reported`, `allocations_wait_for_a_report`, `freed_blocks_are_reported_once`) on both architectures, and `cargo xtask bench --check` with `balloon.again_blocks` lower than main's

## 3. What stays free

- [x] 3.1 The kernel heap's runs of several pages from the top of memory, within a bounded window (D4); verify a host property test against a plain search, the window's fallback, `density.returned_bytes` over four rounds on TCG, and the instruction counts of `fork`, `spawn_from_template`, `crowded_*` and `cow_fault` unchanged on both architectures
- [x] 3.2 The 14 suspends timed before the boot's first export, and the one after it as `breakdown.suspend.after_export_us` (D5); verify a bench run on main prints it per VMM, and that the baselines this order lowers come from runs of it (`cell.resume_eager_us`, and `cell.suspend_us` on `amd-epyc-7763`) (printed for all four VMMs in 56 runs of main, 52359624957 to 52710742317; the baselines of #1001 against the 11 of them on `amd-epyc-7763`: medians 0 to 5 % lower)
