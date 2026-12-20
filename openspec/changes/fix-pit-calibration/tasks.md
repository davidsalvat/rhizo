# Tasks

## 1. Cause

- [x] 1.1 Reproduce: 60 PIT calibrations on `q35` under four host busy loops, against the APIC timer's (temporary in-kernel output, removed); verify the figures of the proposal

## 2. Fix

- [x] 2.1 `rhizo_core::clock` (`tightest`, `frequency`) with host tests; verify `cargo test -p rhizo-core clock`
- [x] 2.2 The PIT calibration from bracketed readings of the latched count, measured again if the count ran out (D1); verify the 60 calibrations under the same load within 0.05%

## 3. Checks

- [x] 3.1 Verify `cargo xtask ci` on x86_64 and AArch64, `cargo xtask --arch x86_64 test --only ktest --vmm qemu-q35`, and `openspec validate fix-pit-calibration --strict`
