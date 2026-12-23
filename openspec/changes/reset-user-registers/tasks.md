# Tasks

## 1. Reproduce

- [x] 1.1 The cell `registers` and three tests in `kernel/src/tests/leaks.rs`; verify on main's `arch` code that the first two fail on x86_64, with and without KPTI, and the third on AArch64 (`SCXTNUM_EL0`), all on 1 and on 4 CPUs

## 2. Fix

- [x] 2.1 x86_64: null selectors and a forced FS base when the CPU changes cell, on both entries; verify `cargo xtask --arch x86_64 test --only ktest` and `--only ktest-smp`
- [x] 2.2 AArch64: `close_registers` and an exact `CPACR_EL1` on every CPU; verify the same steps with `--arch aarch64`

## 3. Cost

- [x] 3.1 `cell.switch_insns`, `cell.fork_insns`, `cell.resume_insns` and the system call before and after; verify `cargo xtask bench --icount-only --check` passes with the baseline unchanged
