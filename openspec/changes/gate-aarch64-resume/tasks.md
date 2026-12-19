# Tasks

## 1. Order

- [x] 1.1 Print `rhizo-net` and `rhizo-snapshot` right after `rhizo-wasm` in `kernel/src/cell/bench.rs`; verify `cargo xtask --arch aarch64 bench --icount-only --env ci-arm --check` holds `cell.resume_insns` and `cell.tcp_resume_insns` on `qemu-virt-icount` and passes, and `cargo xtask --arch x86_64 bench --icount-only --env ci --check` reports no x86_64 count over its gate

## 2. Gate

- [ ] 2.1 `ci-arm` entries for `cell.pipe_rtt_insns`, `cell.loopback_rtt_insns`, `cell.tcp_resume_insns`, `cell.suspend_insns`, `cell.resume_insns`, `cell.resume_eager_insns` and `cell.resume_touch_insns` on `qemu-virt-icount`, from this change's `icount-aarch64` run (`bench-aarch64-medians`); verify the job's results hold all seven and the job passes with them, and `git diff bench/baseline.json` adds entries only
- [x] 2.2 `bench/README.md`: which AArch64 figures the time limit leaves out, and why; verify `cargo xtask check` (links)

## 3. Checks

- [ ] 3.1 Verify `openspec validate gate-aarch64-resume --strict`, `cargo xtask check` and `cargo xtask ci`; report the `icount-aarch64` job's time against the run before this change
