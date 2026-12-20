## ADDED Requirements

### Requirement: Server workload under instruction counting
The server workload SHALL finish under `--accel icount` (QEMU
`-icount shift=0,sleep=off`) on both architectures: on AArch64 the
kernel SHALL wait for its timer while idle without leaving QEMU's
virtual timer as the only timer QEMU keeps (design D2 of
`density-tail`).

#### Scenario: AArch64 under instruction counting
- **WHEN** `cargo xtask --arch aarch64 bench --workload server --accel icount --cells 4000` runs on `qemu-virt`
- **THEN** the load finishes within the run's timeout and the results contain `density.wake_p99_us` for `qemu-virt`

#### Scenario: x86_64 under instruction counting
- **WHEN** `cargo xtask --arch x86_64 bench --workload server --accel icount --cells 4000` runs on `qemu-microvm`
- **THEN** the load finishes within the run's timeout and the results contain `density.wake_p99_us` for `qemu-microvm`
