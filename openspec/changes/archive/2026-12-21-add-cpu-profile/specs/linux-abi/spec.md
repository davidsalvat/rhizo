## ADDED Requirements

### Requirement: CPU profiles
Every cell SHALL have a CPU profile, `host` or `baseline`, which bounds
what it learns of the CPU. `host` SHALL show the cell everything the
host has, as before. `baseline` SHALL show the host's capabilities
intersected with a fixed baseline per architecture: on x86_64 the
x86-64-v2 level of the psABI, on AArch64 FP, Advanced SIMD and
`HWCAP_CPUID`. A cell made from another cell (a fork, a child, a copy of
a template) SHALL have that cell's profile.

#### Scenario: A child of a baseline cell
- **WHEN** a cell run with the `baseline` profile spawns a child from a program
- **THEN** the child sees what its parent sees of the CPU

#### Scenario: A host cell
- **WHEN** a cell runs with the default profile
- **THEN** it sees the CPU as before this change, and runs exactly as before

### Requirement: CPUID under a CPU profile
On x86_64 a cell whose profile hides a feature the host has SHALL run
with CPUID faulting, and the kernel SHALL answer its `CPUID` with leaves
1, 7 (subleaves 0 and 1) and `0x8000_0001` masked to the profile's
instruction-set bits, every other bit and leaf as the CPU reports it,
and resume it after the instruction. Where the CPU has no CPUID faulting,
such a cell SHALL NOT run, and the reason SHALL be given.

#### Scenario: A baseline cell reads CPUID
- **WHEN** a cell with the `baseline` profile runs `CPUID` leaf 7 on a CPU with CPUID faulting
- **THEN** it finds none of AVX2, BMI2, SHA or AVX-512, and the instruction after `CPUID` runs next

#### Scenario: No CPUID faulting
- **WHEN** a cell is to run with the `baseline` profile on a CPU without CPUID faulting (QEMU without KVM)
- **THEN** it is refused with "this CPU cannot hide CPUID features from cells", and no cell runs

## MODIFIED Requirements

### Requirement: ID registers read at EL0
A read of an AArch64 ID register by cell code (`MRS` with op0 3, op1 0,
CRn 0, CRm 0 to 7) SHALL be answered by the kernel as Linux answers it:
`MIDR_EL1` and `REVIDR_EL1` as the CPU has them, `MPIDR_EL1` with only
bit 31 set, every other register as zero; the cell resumes after the
instruction. Under the `baseline` CPU profile `MIDR_EL1` and
`REVIDR_EL1` SHALL read as zero, so that no program tunes itself to one
CPU model.

#### Scenario: A program reads the ID registers
- **WHEN** a static glibc program reads `MIDR_EL1`, `MPIDR_EL1` and `ID_AA64ISAR0_EL1` in a cell on AArch64
- **THEN** it finds a non-zero `MIDR_EL1` and `MPIDR_EL1` equal to bit 31, prints what it prints on Linux and exits with 0

#### Scenario: OpenBLAS picks its kernels
- **WHEN** numpy loads OpenBLAS in a cell on AArch64, which reads `MIDR_EL1` when `HWCAP_CPUID` is set and otherwise opens files under `/proc` and `/sys`
- **THEN** it reads the register and computes, and does not fault

#### Scenario: Any other undefined instruction
- **WHEN** cell code runs an undefined instruction that is not such a read, or writes an ID register
- **THEN** the cell ends with a fault, as before

#### Scenario: Identity hidden by the baseline
- **WHEN** a cell with the `baseline` profile reads `MIDR_EL1` on AArch64
- **THEN** it reads zero, and `AT_HWCAP` is the same as under `host`
