## ADDED Requirements

### Requirement: CPU state is the kernel's own
Every CPU SHALL run cells with control registers whose every bit the kernel
chose: `CR0`, `CR4` and `EFER` on x86_64 and `SCTLR_EL1` on AArch64 SHALL
hold no bit left by the VMM or by reset. On x86_64 there SHALL be no way
into the kernel but its own gates and `SYSCALL`, and a cell SHALL NOT read,
on a CPU with UMIP, where the kernel's descriptor tables are or which CPU
runs it from them.

#### Scenario: Registers read back
- **WHEN** the control registers of every CPU are read after it started
- **THEN** each holds the kernel's value, with the features that CPU has, and `SYSENTER_CS` and `CSTAR` hold 0

#### Scenario: Descriptor tables asked for
- **WHEN** cells run `SGDT`, `SIDT`, `SLDT`, `STR` and `SMSW` on a CPU with UMIP
- **THEN** each of them ends as for any fault
