# Proposal

## Why

A snapshot taken on one machine can be loaded on another: `rhizo save`,
`rhizo load`, bundles and snapshot transfers carry a cell between hosts.
Nothing records what the cell learned of the CPU. glibc, OpenBLAS, V8
and CPython pick their code paths once, at start-up, from what the CPU
reports. A cell that started on a host with SHA-NI, BMI2 or AVX-512 and
is loaded on a host without them can run an instruction the new CPU
lacks. The cell dies with an undefined-instruction fault, possibly long
after the load. Or, worse, it takes another path than the one it was
tested on.

Firecracker solves this with CPU templates: the VMM masks CPUID and the
ID registers to a fixed model, so a snapshot can be restored on any
host of a class. Rhizo has no VMM under each cell, but its kernel
already decides what a cell sees of the CPU:

- `AT_HWCAP` in the auxiliary vector (AArch64);
- the ID registers read at EL0, which the kernel answers (AArch64);
- `CPUID`, which cells run directly (x86_64).

This change pins those to a profile that is part of the cell's state.

## What Changes

- **A CPU profile per cell (design D1).** It is the set of capabilities
  a cell may see.
  - `host` (the default): everything this host has, as today.
  - `baseline`: the host's capabilities intersected with a fixed
    baseline per architecture. On x86_64 that is the x86-64-v2 level of
    the psABI. On AArch64 it is FP, Advanced SIMD and `HWCAP_CPUID`, and
    `MIDR_EL1` and `REVIDR_EL1` read as zero, so the program does not
    tune itself to one CPU model.
- **Per domain and per template (D2).** `run` picks the profile of a
  root. Every cell made from a cell (fork, child, template copy) keeps
  its maker's. A template therefore carries its profile to every copy.
- **Enforcement (D3).**
  - AArch64: the auxiliary vector and the ID register reads follow the
    profile.
  - x86_64: a cell whose profile hides something the host has runs with
    CPUID faulting. The kernel answers its `CPUID` with the profile's
    feature bits. A CPU without CPUID faulting cannot run such a cell,
    and saying so is the answer.
- **Recorded in the snapshot (D4).** Snapshot format version 18 records
  the profile's name and the feature words the cell was allowed to see.
  The upgrade from version 17 records "the host's, unrecorded", the
  behavior of every snapshot so far.
- **Refused where it cannot be kept (D5).** Resuming or loading a
  snapshot whose recorded features the host lacks fails. The reply names
  the profile and the missing features, for example `cpu profile host
  needs sha, bmi2, which this CPU lacks`. No cell is made. It never
  crashes and never runs with fewer features than it saw.
- **Control plane (D6).** `rhizo run --cpu-profile host|baseline`. The
  profile is an optional trailing field of control protocol version 6,
  as #286 did for builders: `encode_as(5)` returns `Error::Version` when
  it is set. No new protocol version.

## Capabilities

### Modified Capabilities

- `linux-abi`: what a cell sees of the CPU follows its profile.
- `snapshots`: the profile is recorded (version 18) and checked at
  resume and load.
- `control-plane`: `run --cpu-profile`.
- `architectures`: the arch hooks behind the profile, on both
  architectures.

## Impact

- New: `crates/rhizo-cell/src/cpu.rs` (profiles, feature words, the
  baselines, names, the `CPUID` answer), with host tests;
  `kernel/src/cell/cpu.rs` (resolving and checking a profile);
  `kernel/src/tests/cpu.rs`; a test cell `cells/src/bin/cpuview.rs`.
- Changed:
  - `crates/rhizo-cell/src/lib.rs`: `Cell::cpu`;
  - `kernel/src/arch/{aarch64,x86_64}/user.rs`: host features, CPUID
    faulting, the profile in `emulate`;
  - `kernel/src/cell/{slice,gang,snapshot,children}.rs`: one call each;
  - `crates/rhizo-snapshot`: the tree section's `cpu` part, version 18,
    the upgrade from 17;
  - `crates/rhizo-control/src/lib.rs`: `Run::cpu_profile`;
  - `cli`: `run --cpu-profile`;
  - `kernel/src/control.rs`: the profile at `run`, the refusal at
    `resume` and `load`.
- Hotspots:
  - snapshot format version 18, reserved by the coordinator;
  - not `kernel/src/cell/{live,sched,host}.rs`;
  - not the control protocol version;
  - not `bench/baseline.json` or `docs/security.md`. The icounts are
    shown not to move beyond noise (`cargo xtask bench --icount-only`).
- No new dependency.
