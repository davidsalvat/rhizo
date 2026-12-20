# Proposal

## Why

On QEMU `q35` without KVM, the in-kernel test
`timed_waits_last_as_long_on_every_cpu` once failed: CPU 0's longest of
three 20 ms waits measured 17.6 ms. The wait was not short. The clock
that measured it ran 13.6% fast, so every wait and every clock read made
with that boot's clock was wrong by the same amount, including cells'
`clock_gettime`, their sleeps and their timeouts.

The cause is the PIT calibration of the TSC frequency (x86_64; used on
`q35`, which has a PIT and no CPUID frequency leaves under TCG). It
starts channel 2 counting 10 ms, reads the TSC, polls the speaker port
until the count runs out, and reads the TSC again. Any delay between the
moment the count runs out and the moment the poll notices it is added to
the window. Under emulation such a delay happens whenever the host
deschedules QEMU's vCPU thread. Measured on `q35` with four busy loops on
a 4-CPU host, 60 calibrations in a row:

| | Off by more than 0.05% | Off by more than 5% | Worst |
|---|---|---|---|
| Polling (main) | 36 | 24 | +83% |
| Bracketed readings (this change) | 0 | 0 | +0.007% |

The local APIC timer's calibration, the next fallback, already uses
bracketed readings (`fix-tcg-clock-rate`) and stayed within 0.002% in the
same runs.

## What Changes

- The PIT calibration reads channel 2's count (latched) at both ends of a
  window of at least 10 ms. Each end is the tightest of eight readings
  bracketed by TSC reads, timed at its midpoint, as the APIC timer's
  calibration does. A delayed reading widens itself and is passed over.
  It is no longer added to the window.
- A window in which the count ran out (more than 55 ms of delays) is
  measured again, up to three times.
- The selection and the frequency arithmetic move to `rhizo_core::clock`,
  tested on the host.

## Impact

- Specs: `linux-abi`, "The monotonic clock follows real time" (a scenario
  for a busy host).
- Code: `kernel/src/arch/x86_64/timer.rs`, `crates/rhizo-core/src/clock.rs`.
- AArch64 is unaffected: its counter frequency is `CNTFRQ_EL0`, never
  measured.
- KVM (QEMU with KVM, Firecracker, Cloud Hypervisor) takes KVM's clock and
  never reaches the PIT.
