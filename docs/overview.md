# Rhizo in depth

The [README](../README.md) shows what Rhizo is for and what it does, mostly in
pictures. This page keeps the longer explanations: the problem, the thesis
and its targets, everything a cell can do today, how the benchmarks compare
fairly, the principles and how to build and test the kernel. How the system
behaves is specified in [`openspec/specs/`](../openspec/specs/); where it goes
next is in [`vision.md`](vision.md) and [`cell-hierarchy.md`](cell-hierarchy.md).

## The problem

An AI agent that runs code today sits on top of a tall stack: an
orchestrator, host Linux, a VMM or a userspace kernel, and often a guest
Linux under the agent. Every layer was designed for something else, and what
agents need most (fast suspend and resume, cheap clones of the whole
environment, strict isolation of untrusted code) is bolted on from the
outside.

Agent workloads look nothing like classic services:

| Classic service | AI agent |
|---|---|
| Long-lived, always on | Short bursts, mostly idle (waiting for a model or a human) |
| Trusted code | Untrusted, model-generated code |
| Tens per node | Thousands per node, most of them asleep |
| Scaling means more replicas | What matters is suspending and resuming quickly |
| Static permissions | Per-task permissions: tools, network, secrets |

Rhizo explores what happens when those needs are the design center of the
kernel itself. Underneath, it rebuilds memory, scheduling and isolation
around the agent; on top, the goal is that none of it shows. The name comes
from the *rhizome*: an underground stem that branches into independent shoots
(fork), can regrow a whole plant from a fragment (snapshot) and lies dormant
until it sprouts again (suspend and resume).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="img/compare-dark.svg">
    <img src="img/compare.svg" alt="Three stacks side by side. Container: agents on a host Linux kernel shared by every container; starts fast, but the walls are one shared kernel and pausing and cloning are added from outside. MicroVM: each agent on its own guest Linux and VMM over host Linux and KVM; strong walls, but a whole operating system boots per agent and pausing and cloning copy whole VMs. Rhizo cell: many cells on one Rhizo kernel, which creates, pauses, resumes and clones them, over one VMM; walls are the cells' own address spaces, starts take microseconds, and pause and clone are built in." width="800">
  </picture>
</p>

## Two kinds of users, one engine

- **Platforms that run many agents on servers**, where density, cost per agent
  and isolation between customers matter.
- **People running agents on their own computer**, next to a local model,
  where an agent should cost almost nothing while idle.

On a personal computer the model runs next to Rhizo, not inside it: any
model and any runtime, at full GPU speed, with one shared copy of the
weights. Agents live in cells and talk to the model over a local socket;
each agent's state (program, history, files) lives in its cell, and that is
what Rhizo suspends, resumes and forks. The two-click app, the template
catalogue and the local socket are planned.

The full picture, and what the kernel still needs for it, is in
[`vision.md`](vision.md).

## What a cell can do today

A cell runs an unmodified Linux program (Rust or C with glibc, static or
dynamically linked, or an interpreter such as CPython or Node.js) through a
Linux-compatible system call layer. Its whole state (memory, registers,
files, sockets) belongs to the kernel, so the kernel can stop it, copy it and
start it again.

- **Suspend and resume.** A snapshot is a versioned image of the cell. Resume
  is lazy: pages come back on first touch. A snapshot refers to the pages the
  cell still shares with its template or its forks instead of copying them,
  so 50 agents of one template, 45 of them suspended, take 6.6 MB on x86_64
  (60 MB when snapshots copied every page).
- **Fork(n).** Children share the parent's pages, and even its page tables,
  until one of them writes.
- **Templates.** Freeze a cell after its warm-up, then start new cells from it
  instead of from the executable.
- **Snapshots and templates as files.** `rhizo save` writes a suspended cell
  or a template to a file on the host; `rhizo load` brings it into a fresh
  VM, on another boot or another machine of the same architecture. The bytes
  travel over TCP through the VM's network card, admitted with a one-time
  token, while requests stay on the control channel; a loaded file is checked
  (header, CRC-32C, every field), may not name a physical page, and its
  quotas are capped. A cell of a loaded template answers about 10 to 12
  times sooner than a cold agent.
- **Threads.** `pthread_create`, mutexes, condition variables and futexes;
  snapshots, forks and templates carry every thread.
- **Network.** Pipes, `poll`/`select`/`epoll`, Unix and TCP/UDP sockets
  between cells, and a virtio-net card (smoltcp) to reach the outside; the
  kernel keeps a suspended cell's connections open and hands them back on
  resume, and a fork's copies of them are reset.
- **Multi-core.** Cells run in parallel on up to 16 CPUs; CPUs that no other
  cell needs run more threads of a running cell at once (TLB shootdowns on
  x86_64); only system calls on sockets take turns. A host operation on one
  cell (suspend, resume, fork, freeze, kill) stops only the CPUs running that
  cell: the others keep running, and stall about 5 to 7 times less than when every
  CPU stopped.
- **CPython and packages from PyPI.** Unmodified CPython 3.13 runs as a cell,
  its standard library in the cell's own files; a template frozen after its
  imports answers each request without starting the interpreter again. A
  dynamically linked build loads packages installed from their PyPI wheels, C
  extensions included: numpy (with OpenBLAS) and requests. numpy's
  computation takes about as long as in a Linux process in the same kind of
  VM, cold or forked from a warm interpreter.
- **Node.js.** The official Node.js 24 build, dynamically linked and
  unmodified, runs as a cell with its JIT: V8 asks for memory both writable
  and executable, and the kernel gives it pages that are either, changed on
  faults, never both (change `node-jit`); with the JIT a cold start is about
  16 to 24% faster than with `--jitless`. A cell forked from Node.js frozen after
  its warm-up answers in about 4 to 7 ms, against about 30 to 46 ms from a
  cold start, in a cell or as a Linux process (which cannot fork Node.js).
- **Control plane.** `rhizo`, a command-line tool on the host, drives a
  running kernel over its vsock, authenticated with a secret the kernel
  draws at each boot and gives only on its serial line, or over the serial
  line where there is no socket device (every VMM answers); protocol
  version 4 returns a cell's first output with the reply that started it:
  `rhizo up`, `run`, `ps` (`--tree`), `fork`,
  `suspend`, `resume`, `freeze`, `save`, `load`, `attach`, `kill`, `down`;
  `rhizo chat` is an interactive conversation with an agent in a cell, whose
  tools run in the cell, and which can be forked, suspended and picked up
  later ([`demo.md`](demo.md)).
- **Quotas.** The host can cap each cell's memory, CPU time, descriptors and
  sockets; a cell past its quota is refused or ended, not its neighbours, and
  its quotas travel with its snapshots and forks.
- **Volumes.** Directories that outlive cells and the VM, in a file on the
  host, which can grow while cells use them ([below](#volumes)).
- **The cell tree** (change `add-cell-hierarchy`). Cells form
  a tree whose roots each start a domain, with identifiers per domain;
  the host places, re-parents, promotes, suspends and kills subtrees; CPUs
  are shared between domains by weight, with caps per subtree; the kernel
  sends the host an audit record for each tree change, cell creation and
  end, and refused request, which the host keeps in a hash-chained log
  (`rhizo audit tail`, `verify`); snapshots (format version 11) carry a
  cell's place in the tree; budgets carved from the parent, a private
  loopback network per cell and egress policies checked on every socket
  are in too, and so are capability handles, channels between cells,
  shared file views and cells creating children through their kernel
  endpoint.
- **Isolation, reviewed.** Two adversarial reviews of the cell boundary and
  one of frames from the network, with hostile cells, property tests and a
  network fuzzer that keep the findings fixed. The kernel is unmapped while
  cell code runs on x86_64 CPUs open to Meltdown (KPTI; E0PD on AArch64),
  FP/SIMD state switches eagerly against LazyFP, and the kernel is
  kept out of cell memory (SMEP, SMAP, PAN). [`security.md`](security.md)
  lists the threat model, the findings and what is still open;
  [`audit-scope.md`](audit-scope.md) scopes an external audit, which has not
  been done yet.

Out of scope for the proof of concept: real disks, hardware other than
virtio/QEMU, SDKs.

## Volumes

A cell's own files end with it. A **volume** is a directory that stays: what a
cell made durable in it with `fsync` is there after the cell, the VM or the
host ends. All volumes of a VM are in one file of the host, its **store**.

```console
$ rhizo up --store data.img                     # made if missing, 16 GiB
$ rhizo volume create work --size 1G --max-size 8G
$ rhizo run <program> --volume work:/work:rw    # without :rw, to read only
$ rhizo volume grow work --size 4G              # while the cell runs
$ rhizo volume ls
```

**Growing.** `volume grow` gives a volume more room for file contents
(`--size`), for files (`--files`), or both. Its cells keep running, and a write
that found it full works when it is made again. A volume never gets smaller.
Only the host can grow one, not a cell or a client of a scoped socket. A growth
that is refused, for room or for memory, changes nothing.

**The largest size** is fixed when the volume is made, as its place in the
store is laid out for it. `--max-size` sets it; without it, it is four times
`--size`, or less in a store with little room. `volume create`, `grow` and `ls`
show it. A volume that is at its largest cannot go further: make a larger one
and copy the files from a cell that has both.

A volume in use takes memory of the VM for its size, used or not: about
2.3 MiB for each GiB, 512 bytes for each file it may hold, and its cache. All
volumes in use share at most a quarter of the memory the VM has for cells.

**The store** can get longer too, for more or larger volumes: stop the VM and
start it with a larger size, `rhizo up --store data.img --store-size 64G`. It
never gets shorter, and what is in it stays.

**When the host's disk is full.** The store is a sparse file: `ls -l` shows its
full size, `du` what it really takes, which grows as volumes fill. So volumes
can promise more than the host's disk has. `rhizo up`, `volume create` and
`volume grow` warn when they do, and go on. If the disk does fill up:

- The volume whose write found no space **fails**: every call on it returns
  `EIO`, not `ENOSPC`, which is for a volume that is full itself. Volumes that
  were writing at that moment may fail with it; the others go on.
- What `fsync` had acknowledged is kept. What was written after that may be
  lost.
- Free space on the host first. The volume works again once no cell holds it
  and it is given to a cell again, or after `rhizo down` and `rhizo up`.

## Thesis

The proof of concept must demonstrate one measurable claim:

> A kernel whose unit is the agent cell can create, suspend, resume and fork
> cells running real Linux programs orders of magnitude faster than today's
> microVM- and userspace-kernel-based sandboxes.

A cell is born inside a kernel that is already running, so it is closer to a
process than to a VM. The measurements therefore come in two tiers: a cell
against a Linux process doing the same operation in the same kind of VM (the
like-for-like gain, and the smaller one), and whole microVMs and sandboxes,
shown for scale. Resume is shown lazy (pages come back on first touch) and
eager (every page restored first).

The targets are hypotheses the proof of concept must validate. Where they
stand:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="img/scorecard-dark.svg">
    <img src="img/scorecard.svg" alt="The three thesis targets, all met: fork of a 50 MB cell under 1 ms, resume from memory under 100 µs, a few KB per idle cell. Measured values are in the README's tables." width="800">
  </picture>
</p>

The figures other projects publish, next to the targets. They were measured
on different hardware with different methods, so they are orders of
magnitude to aim at, not a like-for-like comparison; the like-for-like numbers
are in the [README](../README.md#how-fast).

| Metric | Rhizo target | Firecracker | Unikraft | Hyperlight |
|---|---|---|---|---|
| Boot: VMM launch → guest ready (KVM) | **≤ 10 ms** (kernel part ≤ 1 ms) | < 125 ms to a Linux guest accepting API calls[^fc] | < 1 ms guest boot, ~3 ms including the Firecracker VMM[^uk] | sub-millisecond partition creation, no guest OS (reported)[^hl] |
| Resume a suspended cell / VM | **< 100 µs** (in-kernel, no VMM) | 4–28 ms snapshot restore reported[^fcr] | — | ~0.9 ms snapshot restore (hyperlight-unikraft v0.16)[^hlu] |
| Fork a 50 MiB cell | **< 1 ms** (stretch: < 200 µs with lazy copy-on-write) | no native fork (snapshot + restore of a copy) | no native fork in the open-source core | no native fork |
| Idle cell overhead | **a few KiB** plus its own pages | a microVM per sandbox (MiBs) | a microVM per app | a micro-VM per sandbox |

[^fc]: Agache et al., *Firecracker: Lightweight Virtualization for Serverless Applications*, NSDI 2020.
[^uk]: [Unikraft performance documentation](https://unikraft.org/docs/concepts/performance).
[^hl]: [Firecracker vs Microsoft Hyperlight](https://www.pandastack.ai/blog/firecracker-vs-microsoft-hyperlight/) (qualitative, not an official measurement).
[^fcr]: [Benchmarking Firecracker boot and restore](https://numavm.com/blog/2026-03-10-1-second-boot/) and [Restoring uniqueness in microVM snapshots](https://arxiv.org/pdf/2102.12892).
[^hlu]: [hyperlight-unikraft v0.16.0 release notes](https://github.com/hyperlight-dev/hyperlight-unikraft/releases/tag/v0.16.0).

## How the measurements are made

`cargo xtask bench` measures Rhizo and the existing mechanisms in the same
run, on the same machine, with the same clock. Rhizo and the Linux processes
it is compared with both run inside Firecracker; CRIU and gVisor run on the
host. The figures are also given in retired instructions under QEMU `-icount`, which are the same on
every run. Shared runners are noisy, so figures move between runs;
publishable numbers will come from a dedicated machine. Every metric,
environment and baseline is described in
[`bench/README.md`](../bench/README.md).

The same agent taken through cold start, suspend, resume and fork, once
as a cell and once as a Firecracker microVM with VM snapshots, is compared
in [`comparison.md`](comparison.md), losses included.

Two reference workloads run the kernel the way its two kinds of users will
([`bench/README.md`](../bench/README.md#reference-workloads)), on every VMM of
the same run:

- **Laptop**: 50 agents opened from one template in a 512 MiB VM, 45 of them
  suspended, take 6.6 MB together; opening one takes a few microseconds
  (about 50 to 80 µs on Firecracker), and while every agent waits the VM's
  CPUs wake about once a second.
- **Server**: 10,000 busy cells in a 1 GiB VM with one vCPU, about 35,000 to
  46,000 operations per second; the 99th percentile of the time a cell waits
  to be woken (about 0.4 to 4.7 ms, Firecracker the slowest) is gated like the
  other figures. Pushed until memory runs out (about 46,000 to 48,000 idle
  cells), the kernel refuses new cells cleanly and gets every byte back, its
  heap included.

## The numbers, in ranges

What recent CI runs gave, up to 26 December 2026; the README's chart and
tables come from one run.

- **Node.js** forked from a warm template answers in about **4 to 8 ms**,
  against **30 to 60 ms** from a cold start; a Linux process cannot fork
  Node.js at all. With its JIT (under write-or-execute pages), a cold start is
  about **16 to 24% faster** than with `--jitless`.
- **numpy** runs **about as fast as in a Linux process** in the same kind of
  VM: a fork after `import numpy` takes 9 to 21 ms in either, and cold
  starts are within about 15% of each other.
- **Suspend** moves a cell's frames into its snapshot instead of copying
  them: an 8 MiB cell suspends in about **10 µs** (90th percentile 10 to
  13 µs), against about **880 µs** when every page was copied, and
  resumes eagerly in about **3 µs**, against about **590 µs**. A second
  suspend after one request holds **6.5 KB** beside its frames.
- **Against Firecracker, through files on the host** (the same work on
  both sides, [comparison](comparison.md)): a diff after one request
  reaches a file in **1.1 to 1.2 ms**, 4 to 22 times faster than
  Firecracker's diff snapshot, and is **38 to 40 KiB** against **1.0 to
  1.3 MiB**; a whole save is 2.5 to 18 times faster (Firecracker writes
  the VM's 512 MiB). **Loading a whole file loses**: 108 and 855 ms until
  the answer at 16 and 128 MiB of state, 2.1 to 2.6 times slower than a
  Firecracker restore, because its bytes cross TCP into the VM at about
  80 to 160 MiB/s. Kept in the VM's memory with no file, a suspend takes
  18 to 29 µs.
- **The same agent in CPython, against Firecracker**
  ([comparison](comparison.md#the-same-agent-in-cpython)): a cold
  start until the answer takes **12 and 38 ms** at 16 and 128 MiB of
  state, 34 and 23 times faster, and a copy **1.9 and 8.0 ms**, 36 and 47
  times faster. With one to ten instances Rhizo **takes more host memory**
  (61 against 34 MiB for one, at 16 MiB); with 100 it takes 1.6 to 2.9
  times less.
- **On a laptop**, 50 agents of one template with 45 suspended take
  **6.6 MB** together, down from **60 MB** before snapshots referred to the
  pages they share.
- **A template saved to a file** and loaded into a fresh VM answers about
  **10 to 24 times sooner** than a cold agent (1.3 to 2.8 ms against 20 to
  36 ms) since the control channel moved to vsock; 2.6 to 4.1 times before.
- **Host operations** on one cell stall the others about **5 to 7 times
  less**: 14 to 22 µs against 80 to 143 µs when every CPU stopped (4 to 5
  times less on Cloud Hypervisor).
- **10,000 busy cells** on one vCPU: the 99th percentile of the wait to wake
  stays between **53 µs and 4.7 ms** depending on the VMM and the run
  (Firecracker the slowest), back to where it was before the cell tree once
  cells that leave no longer cost every other cell a pass over the tree, and
  is gated on main like every other timing.
- For scale: a cell starts a program and runs it to its end in **6.5 to
  8.1 µs**, 62 to 85 times faster than a Linux process in the same VM, and
  forks while holding 50 MiB in **1 to 3 µs**.

## Under the hood

One Rhizo kernel runs in one VM; cells are unmodified Linux programs above
it. The host drives the kernel with `rhizo` over the VM's virtio socket
device (vsock), or its serial line where it has none, on QEMU, Firecracker
and Cloud Hypervisor alike. A vsock connection is served only once it
presents a secret that the kernel draws at each boot and prints only on its
serial line, which the host keeps in memory and out of its logs. A request
that starts a cell sees the cell's first output in about **0.1 to 0.17 ms**,
now that protocol version 4 returns it with the reply that started the cell,
against 0.2 to 0.25 ms before and 3 to 5 ms when every byte crossed the
serial line. Cells reach the model through the VM's network
card.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="img/architecture-dark.svg">
    <img src="img/architecture.svg" alt="Architecture. On the host machine, Linux with KVM, the rhizo command-line tool talks to the rhizo server, which owns one VM (QEMU, Firecracker or Cloud Hypervisor) and reaches the kernel's control loop over the VM's vsock, authenticated with a per-boot secret (or its serial line); your model runs on the host and is reached through the VM's network card by the sockets layer. In the VM, cells (an agent, a fork, a template, tools) run above the Rhizo kernel, written in Rust: control loop (rhizo-control), Linux system calls (rhizo-abi), sockets (rhizo-net), files (rhizo-fs), memory and copy-on-write (rhizo-mm), scheduler (rhizo-sched), cells, ELF and quotas (rhizo-cell) and snapshots (rhizo-snapshot), over narrow hardware interfaces (rhizo-hal, arch for AArch64 and x86_64, virtio) so the core is tested on the host." width="800">
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="img/hostops-dark.svg">
    <img src="img/hostops.svg" alt="Four CPUs run cells A, B and X over time while the host suspends cell X. Before, every CPU stopped for the operation, so A and B waited too. Now only the two CPUs running X stop, and A and B keep running." width="800">
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="img/snapshot-path-dark.svg">
    <img src="img/snapshot-path.svg" alt="A cell travels as a file. On machine A, rhizo save sends a request with a one-time token over the control channel (vsock, or the serial line); the kernel suspends cell 7 and sends its bytes over TCP through the VM's network card to rhizo, which writes agent.snap ending in a CRC-32C checksum. On machine B, rhizo load asks the kernel to fetch the file the same way; the kernel checks the header, the checksum and every field, caps the quotas, then resumes the cell or forks copies of the template." width="800">
  </picture>
</p>

A cell started with `rhizo run --cpu-profile baseline` sees only a fixed
set of CPU features for its architecture, not everything its host has, and
its snapshots record that set: it can then be loaded or resumed on another
class of machine. A host that lacks a feature the snapshot needs refuses it
with a clear error, never a crash. On x86_64 this needs CPUID faulting,
which KVM gives every guest (Firecracker, Cloud Hypervisor, QEMU with KVM).

The kernel is a set of library crates tested on the host, plus a thin
platform layer for each architecture; [`AGENTS.md`](../AGENTS.md) has the code
map and [`openspec/specs/`](../openspec/specs/) how each part behaves.

## Principles

- **Primitives in the kernel.** Snapshot, resume, fork and capabilities are
  native kernel operations, not features added on top.
- **Linux ABI, not Linux code.** Cells run unmodified Linux binaries through a
  Linux-compatible syscall layer. No GPL code is copied into this repository.
- **Deterministic by design.** All hardware access goes through narrow
  interfaces so the kernel core can run inside a deterministic simulator.
- **Performance is a test.** Benchmarks run in CI with thresholds; a
  regression fails the build.
- **Specs first.** Every behavior is specified before it is built (see
  [`openspec/`](../openspec/)).
- **Open for real.** MIT licensed, no proprietary core, no "open core" bait.
- **Model-agnostic.** Contribute with any AI coding agent, or with none.

## Building and testing

You need [rustup](https://rustup.rs) (the pinned toolchain installs itself)
and QEMU 8.2 or later; the C test cells also need gcc with a static glibc.
On Debian/Ubuntu:

```bash
sudo apt-get install qemu-system-x86 gcc libc6-dev
```

Boot the kernel, run the in-kernel tests and every cell:

```bash
cargo xtask test
```

Benchmarks (Firecracker and Cloud Hypervisor need KVM; `xtask` downloads
pinned releases on first use):

```bash
cargo xtask bench
```

`cargo xtask check` is the fast loop (format, lints, host tests, crate rules)
and `cargo xtask ci` runs everything CI runs. [`AGENTS.md`](../AGENTS.md) has
the whole feedback loop and the code map.

x86_64 is the architecture developed and tested. The AArch64 port, which was
the primary one until December 2026, is frozen: its code stays behind the thin
`arch/` layer, untested and unmaintained
([why](../openspec/changes/freeze-aarch64/proposal.md)).
