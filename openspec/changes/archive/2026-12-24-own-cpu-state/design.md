# Design

## D1. Whole values

Reading a register, changing some bits and writing it back keeps every bit
nobody thought of. The entry code now loads constants: `cpu::CR0`,
`cpu::CR4` and `cpu::EFER_BITS` on x86_64, `boot::SCTLR` on AArch64, the same
on the boot CPU and the others. Later code adds only what depends on the
CPU: UMIP, SMEP, SMAP, PCIDE and automatic IBRS on x86_64, and SPAN cleared
on AArch64 where there is PAN. A test reads the registers back on every CPU
and compares every bit but TS, which follows the FP/SIMD state, and PCIDE.

## D2. The bits of `SCTLR_EL1`

Bits not listed are 0.

| Bit | Name | Why 1 |
|---:|---|---|
| 0, 2, 12 | M, C, I | MMU and caches |
| 3, 4 | SA, SA0 | a misaligned stack pointer faults, in the kernel and in cells |
| 6 | nAA | unaligned atomics that FEAT_LSE2 allows work |
| 7, 8 | ITD, SED | RES1 where EL0 has no 32-bit code; no cell has any |
| 11, 22 | EOS, EIS | RES1 without FEAT_ExS; with it, exceptions keep synchronizing |
| 15, 26 | UCT, UCI | cells read `CTR_EL0` and clean caches by address (JITs) |
| 16, 18 | nTWI, nTWE | `WFI` and `WFE` in a cell do not trap |
| 20 | TSCXT | RES1 without FEAT_CSV2_2; with it, `SCXTNUM_EL0` traps |
| 23 | SPAN | RES1 without PAN; cleared where there is PAN |
| 28, 29 | nTLSMD, LSMAOE | RES1 without FEAT_LSMAOC; 32-bit code only |

Of the bits left at 0, these matter for cells: A (no alignment checks), UMA
(`DAIF` traps), DZE (`DC ZVA` traps, and `DCZID_EL0` says so), E0E and EE
(little endian), WXN, EnTP2 (`TPIDR2_EL0` traps), the pointer
authentication enables (its instructions do nothing), and the memory
tagging, `MOPS` and `LS64` controls.

## D3. What a CPU starts with

By reading the kernel, for the boot CPU and the others alike. "Whole" is
written by the kernel with every bit; before this change those marked with
a star were added to.

| x86_64 | Kernel | Can a cell use it? |
|---|---|---|
| GDT, IDT, TR | whole, exact limits; only `int3`'s gate is open to ring 3 | no |
| I/O bitmap | its offset is past the TSS | no: `in` and `out` fault |
| LDTR | null (`null-local-table`) | no; it could before |
| `CR0`* | whole | sees NE at work |
| `CR4`* | whole, and what the CPU has | UMIP closes `SGDT` and the like; TSD, PCE, FSGSBASE, PKE and OSXSAVE are 0 |
| `EFER`* | whole | no |
| `SYSENTER_CS`, `CSTAR` | 0 (before: never written) | no: they fault, or need 32-bit code, and there is no segment for it |
| `KERNEL_GS_BASE` | 0 (`cheaper-register-reset`) | it is its GS base, always 0 |
| DR0 to DR7 | never written; off out of reset | no: `MOV DR` faults |
| XCR0 | never written | no: OSXSAVE is 0 |
| `IA32_PAT` | never written; its reset value is the one the page tables assume | no |
| `TSC_AUX` | never written; 0 out of reset | reads it with `RDTSCP`: the same for every cell |

| AArch64 | Kernel | Can a cell use it? |
|---|---|---|
| `SCTLR_EL1`* | whole | runs under it (D2) |
| `CPACR_EL1`, `CNTKCTL_EL1`, `MDSCR_EL1`, MAIR, TTBR, VBAR | whole | no |
| `TCR_EL1` | whole, then E0PD and the ASID size | no |
| `TPIDRRO_EL0` | 0 | reads the 0 |
| `PMUSERENR_EL0` | 0 where there is a PMU | no |
| `AMUSERENR_EL0` | 0 where there are activity monitors (before: never written) | no |
| `ACTLR_EL1` | never written; defined by each CPU | no |
| `CPTR_EL2`, `MDCR_EL2` | never written, where the VMM enters at EL2 | no |

## D4. Floating-point errors as signals

Vector 16 joins 19, which raised `SIGFPE` already, and so does AArch64's
class 0x2c, for the CPUs that can trap floating-point exceptions. As with
19, `si_code` is 0, where Linux says which error it was: that is in the
saved FP state, which this does not read.

With NE the kernel's own x87 instructions could meet an error that a cell
left pending. There are two, in `fp_load`'s scrub of the x87 pointers, and
`FNCLEX`, which does not wait, comes before them; `FXSAVE` and `FXRSTOR` do
not wait either.

## D5. Not tested

No runner has an AArch64 CPU under KVM, so `SCTLR_EL1` is tested under
QEMU's emulation only. Nothing the tests run on has activity monitors or
traps floating-point exceptions on AArch64.

That `FNCLEX` comes first in the scrub (D4) is not held by a test either:
with it removed, the test of a pending error still passes under QEMU. The
scrub runs only there, where `EMMS` and `FILD` let the pending error by, and
on AMD CPUs without `XSAVEERPTR`, which no runner has.
