# Compare Rhizo with Firecracker microVM snapshots

## Why

Rhizo's thesis is that creating, suspending, resuming and forking an
agent's environment natively, as a cell, is much cheaper in time and in
memory (and so in agents per machine) than doing it with whole-VM
snapshots, the way agent sandboxes run today: one Firecracker microVM per
agent, paused and snapshotted to a file, restored into a new Firecracker
process.

Nobody has measured that claim. `cargo xtask bench` compares pieces of it
(spec `comparisons`: a Firecracker restore of a guest that only prints a
line, Linux processes, CRIU, gVisor), but never the same agent, holding
real state, taken through the same operations on both sides. Without
that comparison the thesis is a promise; with it, it is a number that can
be wrong, and the places where Rhizo loses become visible too.

## What Changes

- **A workload that runs unchanged on both sides.** `cells/c/agent_state.c`,
  a static C program: it writes a given amount of state (16 MiB and
  128 MiB are measured), prints `agent-ready`, then answers every line on
  its standard input with a digest that reads one word of every page of
  its state. The same binary is a Rhizo cell and the `/init` of a Linux
  guest (design D2).
- **The operations, measured on both sides in the same run, on the same
  runner, with one vCPU and 512 MiB of guest memory** (design D1, D9):
  cold start until the agent answers; one request to a running agent;
  suspend (Rhizo: suspend a cell; Firecracker: pause and a full snapshot,
  and a diff snapshot); resume until the agent answers (Rhizo: resume the
  snapshot; Firecracker: a new process loading the snapshot); fork of
  N = 1, 10 and 100 copies from one saved state until every copy has
  answered (Rhizo: copies of a frozen template; Firecracker: N restores of
  one snapshot, its memory file mapped privately); and the host memory
  per instance at each N (Rhizo: the VM's PSS divided by N, and the
  kernel's own count per cell; Firecracker: the PSS of the N processes, so
  shared snapshot pages are counted once).
- **Rhizo's side** is a cell benchmark of its own, `bench=compare mib=N`
  on a `bench-cell` kernel booted in Firecracker
  (`kernel/src/cell/bench/compare.rs`); the host reads the VM's PSS at
  the marks the kernel prints (design D6, D9).
- **Firecracker's side** uses the pinned Firecracker release and Linux
  guest kernel `xtask` already downloads with their SHA-256 (design D4).
- **`cargo xtask compare`** runs both sides and writes
  `compare-results.json` (medians, p90, run counts and the runner, as
  `bench` does) and a Markdown table (design D14).
- **`.github/workflows/compare.yml`**: weekly and on demand, on
  `ubuntu-24.04` with KVM. It is not a gate and never reads or writes
  `bench/baseline.json` (design D5).
- **`docs/comparison.md`**: the method, the results of one full run, and
  an honest reading of them, losses included.

### Out of scope

- gVisor (`runsc checkpoint` and `restore`) and a CPython variant of the
  workload: later, optional tasks (design D15).
- AArch64: Firecracker's AArch64 build is not pinned yet and no hosted
  runner has KVM on AArch64; the comparison runs on x86_64.
- Gating: the comparison informs, it never fails a build.

## Capabilities

### Modified Capabilities

- `comparisons`: Rhizo against Firecracker snapshots on the same agent,
  through the same operations, with the host's memory per instance.

## Impact

- New: `cells/c/agent_state.c` (and its line in `cells/expected.rs`),
  `kernel/src/cell/bench/compare.rs`, `xtask/src/versus.rs`,
  `.github/workflows/compare.yml`, `docs/comparison.md`.
- Changed: `crates/rhizo-core/src/options.rs` (`bench=compare`,
  `mib=N`), `kernel/src/workloads.rs` (dispatch), `xtask/src/vmm.rs`
  (marks also read the VMM's PSS), `xtask/src/lib.rs` (the command), an
  in-kernel test in `kernel/src/tests/libc.rs`.
- No hotspot: not `kernel/src/cell/{live,sched,host}.rs`, not the
  snapshot format or the control protocol, not `bench/baseline.json`.
- No hot path changes; no new dependency.
