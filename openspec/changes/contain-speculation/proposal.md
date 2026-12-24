# Proposal

## Why

A cell runs its own native code, so it can train the CPU's predictors and
time its caches. The kernel answers Meltdown (KPTI, E0PD) and LazyFP, and
nothing else: `docs/security.md` leaves Spectre, L1TF and MDS open (O3).
Read in the code of main:

- No barrier runs when a CPU goes from a cell of one domain to a cell of
  another, so what the first trained steers the second.
- The kernel never turns on the CPU's own separation between user and
  kernel predictions (eIBRS, AutoIBRS), and the hypervisor loads the
  guest's setting, not the host's.
- A descriptor number, 32 bits the cell chose, indexes a table after a
  check that a mispredicted branch passes. The kernel maps all memory, so
  one such leak reaches every domain.
- CPU buffers are not cleared on the way back to a cell, on CPUs that
  leak them (older Intel; AMD Zen 3 and Zen 4, TSA).
- `rhizo up` never looks at the host it runs on.

Many tenants in one VM is what Firecracker's production guide tells its
users not to do, so the kernel has to do between domains what a hypervisor
does between VMs.

## What Changes

In this order, each its own pull request:

1. **Mode bits at boot** (P1). Each CPU turns on once the predictor
   separation it offers, and the boot says what is missing.
2. **Host checks** (P2). `rhizo up` reads the host's own report and warns;
   with `--production` it refuses. QEMU's memory is not offered for
   merging.
3. **Masked indices** (P4). Numbers a cell chooses index kernel tables
   through one type that bounds them under speculation too.
4. **A barrier between domains** (P3), when a CPU changes domain and at no
   other switch.
5. **Reports and buffers** (P5). What the kernel cannot see of the CPU's
   protections reaches whoever runs `rhizo up`, and the CPU's buffers are
   cleared on return, on CPUs that need it or where the host forces it.
6. **CPU sets on whole cores** (P7).
7. **Fewer indirect branches** (P8), by generics alone. Retpolines were
   measured and are not used.
8. **Documentation.**
9. **Branch history cleared on entry** (P6), on AArch64. On x86_64 it waits
   for a machine where it closes something.

**What stays open**: where a hypervisor hides IBRS, as on most of the cloud
machines measured, nothing in software keeps a cell from training the
kernel's indirect branches. The kernel says so.

`cell.switch_ns` keeps its meaning, a switch between two domains, and so
pays the barrier: its rise is justified with measured figures.
`cell.switch_same_domain_ns` is added beside it.

### Out of scope, and left open

- **A direct map without other domains' pages** (P9): noted, not planned.
- **One VM per domain** (P10): no code. It is the documented advice for
  tenants hostile to each other.
- **Rowhammer**: no kernel fix; the choice of machine reduces it.
- The last-level cache, the memory bus, the cycle counters, and leaks
  between cells of one domain, which is the tenant.
- Speculation attacks not published yet, or that the kernel trains
  against itself.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `isolation`: predictor separation, the barrier between domains, masked
  indices, cleared buffers and history, and what the boot reports.
- `control-plane`: host checks, `--production`, the kernel's report at
  `rhizo up`, `--clear-buffers`, no page merging, CPU sets on whole cores.
- `benchmarks`: the metrics that show what the barrier costs.

## Impact

- `crates/rhizo-core` (which protections a CPU offers and needs, as pure
  logic), `kernel/src/arch/*/user.rs` and `cpu.rs`,
  `kernel/src/cell/{live,sched}.rs`, `crates/rhizo-fs`, `cli/`,
  `xtask/src/vmm.rs`, `docs/security.md`, `docs/cell-hierarchy.md`.
- No new dependency. No format or protocol version changes.
- Gated counts: P3 adds 3 or 4 instructions to `cell.switch_insns` and
  aims at 1 on `cell.fork_insns`; P4 a few per call that takes a
  descriptor. No limit is raised.
