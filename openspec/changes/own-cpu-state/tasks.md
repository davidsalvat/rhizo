# Tasks

- [x] 1.1 `CR0`, `CR4` and `EFER` written whole on every CPU, UMIP, `SYSENTER_CS` and `CSTAR`; verify `every_cpu_runs_on_the_kernel_s_state` and `registers_the_kernel_does_not_switch_trap` pass (`cargo xtask --arch x86_64 test --only ktest` and `ktest-smp`), and that the second fails without NE and without UMIP
- [x] 1.2 `SCTLR_EL1` written whole on every CPU, and `AMUSERENR_EL0`; verify `every_cpu_runs_on_the_kernel_s_state` passes on AArch64 (`ktest`, `ktest-smp`)
- [x] 1.3 `SIGFPE` for x87 errors and AArch64's trapped floating-point exceptions; verify the host tests of `rhizo-core` and `fault_to_handler` (x86_64), whose program also passes on Linux, and `a_pending_x87_error_stays_with_its_cell`
