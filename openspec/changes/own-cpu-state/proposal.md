# Proposal

## Why

A CPU starts with registers whose value the kernel never chose, and until
`null-local-table` one of them gave cells a descriptor table of their own.
All the others were read through after it (design D3). No other lets a cell
out, but several hold only because the VMM left them at 0, and two are
within a cell's reach:

- `CR0.NE` was 0. An x87 error that a program unmasked still arrived as an
  exception on five runners with KVM (EPYC and Xeon), but was lost under
  QEMU's emulation, and the architecture promises neither.
- `CR4.UMIP` was 0. A cell could read where the kernel's descriptor tables
  are, and from that which CPU it runs on.

On AArch64 most of `SCTLR_EL1` is UNKNOWN out of reset, and the kernel kept
what it found.

## What Changes

- `CR0`, `CR4`, `EFER` and `SCTLR_EL1` are written whole on every CPU, with
  NE, and with UMIP where the CPU has it.
- `SYSENTER_CS`, `CSTAR` and `AMUSERENR_EL0` are set to 0.
- An x87 error, and a floating-point exception on an AArch64 CPU that traps
  them, raises `SIGFPE`; before, it ended the cell whatever its handler.

**What a cell loses**: `SGDT`, `SIDT`, `SLDT`, `STR` and `SMSW` end it.
Linux lets some of them return made-up values, for old Windows programs.

## Capabilities

### Modified Capabilities

- `isolation`: the CPU state cells run on is the kernel's own.
- `linux-abi`: floating-point errors as signals.

## Impact

The entry code and per-CPU set-up of both architectures. It runs once per
CPU: no path that is measured changes.
