# AGENTS.md

Instructions for AI coding agents working on Rhizo. This file follows the open
[AGENTS.md](https://agents.md) convention and is meant to work with any agent or
model. Human contributors should read [CONTRIBUTING.md](CONTRIBUTING.md) too.

## Project

Rhizo is an MIT-licensed operating system kernel, written in Rust, whose basic
unit is the **agent cell**: an isolated environment that can be created,
suspended, resumed and forked natively. See [README.md](README.md) for the
thesis and roadmap.

The project is a proof of concept. It is developed and tested on x86_64,
under QEMU, Firecracker and Cloud Hypervisor.

**AArch64 is frozen** (change `freeze-aarch64`). Its code stays in the tree and
nobody maintains it: do not write, port, build or test anything for it, and do
not delete it. A change to shared code may leave the AArch64 kernel broken.
Where a spec says "both architectures", it means x86_64. Host tests of its
formats still run with the others; one that a shared change breaks for AArch64
alone gets `#[ignore = "AArch64 is frozen"]`, the only exception to rule 9.

## Workflow: specs first (OpenSpec)

This repository uses spec-driven development with
[OpenSpec](https://github.com/Fission-AI/OpenSpec).

- `openspec/specs/` holds the **current** behavior of the system. It is the
  source of truth.
- `openspec/changes/<change-id>/` holds proposed changes: `proposal.md`,
  `design.md`, `tasks.md` and delta specs.
- Do not implement behavior that is not described in an approved change.
  If you need new behavior, propose a change first.
- When implementing a change, follow its `tasks.md` in order and tick each
  task (`- [x]`) only after its stated verification passes.
- Validate changes with `openspec validate <change-id> --strict`.
- After a change is merged, archive it with `openspec archive <change-id>`
  so its deltas are folded into `openspec/specs/`.
- The archive pull request of a change that completes a milestone or adds a
  headline metric also brings the README up to date: take one benchmark run
  (`bench-results.json`, from the `bench-results-N` annotations of a `bench`
  workflow run on main), run
  `python3 docs/img/gen.py <it>` for the graphics and
  `cargo xtask bench --from <it> --readme` for the tables, and check every
  changed image in light and dark themes (no clipped or overlapping text).

## Non-negotiable rules

1. **No GPL or AGPL code.** Never copy code from Linux, LTP, or any copyleft
   project. Reading for understanding is fine; copying is not. Permissive
   code (MIT, BSD, Apache-2.0) may be reused only with its license notice kept.
2. **Hardware boundary.** Kernel core logic must not touch hardware directly.
   All hardware access (console, clock, interrupts, memory-mapped devices,
   power) goes through narrow interfaces so the core can run in a
   deterministic simulator on the host. No hidden dependencies on wall-clock
   time or ambient randomness in core logic.
3. **Every change ships its tests.** Logic that can run on the host gets host
   unit or property tests; hardware-facing code gets in-QEMU tests.
4. **Performance is part of correctness.** Do not regress benchmarked paths.
5. **`unsafe` must be justified.** Every `unsafe` block carries a `// SAFETY:`
   comment explaining why it is sound. Keep `unsafe` in the smallest possible
   scope, ideally inside hardware-facing modules.
6. **Cell state must be serializable.** Any per-cell kernel state (memory,
   registers, file descriptors, timers…) must be designed so it can be
   snapshotted and cloned. This is the core of the project.
7. **Speed first.** Among correct options, choose the fastest. Every
   optimization ships with a benchmark that demonstrates it (a metric in
   `cargo xtask bench`, see `bench/README.md`).
8. **No silent regressions.** No pull request may make a benchmark metric
   worse without a written justification in the pull request; updating
   `bench/baseline.json` is an explicit, justified change.
9. **Tests check behavior, and tests are not weakened.** Tests assert
   observable behavior through public interfaces, not internal details.
   Never weaken, skip, `#[ignore]` or delete a test, or loosen an assertion,
   to make it pass. If the expected behavior really changed, change the spec
   first and justify the test change in the pull request.
10. **Minimal code.** Write the smallest solution that meets the spec: no
    speculative abstractions, no generality nobody uses yet, no new
    dependency without a justification in the design (license included).
    Delete dead code instead of commenting it out.

## Conventions

- Language for code, comments, specs and commits: **English**.
- Rust edition 2024, stable toolchain pinned in `rust-toolchain.toml`.
  Format with `rustfmt`; code must pass `clippy` without warnings.
- Commit messages: imperative mood, short summary line, explain *why* in the
  body. Reference the OpenSpec change id when relevant.
- Keep pull requests scoped to a single change.

## Build and test

Requires the Rust toolchain (via rustup), `qemu-system-x86_64`, plus
gcc with a static glibc for the C cells (`gcc`, `libc6-dev`; to cross-build,
`gcc-x86-64-linux-gnu`), and `zlib1g-dev` to build the CPython cell
(when `RHIZO_CPYTHON_SRC` names its tarball). With `RHIZO_NODE` set, `xtask` downloads the pinned Node.js
build and runs its tests (step `ktest-node`, a kernel of its own in a
1 GiB VM) and benchmarks; with `RHIZO_BUN` set (x86_64), the pinned Bun build,
which compiles the same script (step `ktest-bun`, in 2 GiB; `cargo xtask bench
--workload bun`); with `RHIZO_CPYTHON_SRC` set it also downloads
pinned wheels from PyPI (numpy, requests) for step `ktest-packages` and
the numpy benchmark. With `RHIZO_BROWSER` set, the host tests open the page of
`rhizo web` in Chromium (it needs Bun 1.5.0, and `bun install` and
`bunx playwright install chromium` in `cli/page`). With `RHIZO_LLAMA` set, the host tests download
the pinned llama.cpp CPU build and run the accelerator broker against
`llama-server` on the tiny model in `cli/testdata`. With `RHIZO_DOCKER`
naming a file, the `control` step runs it with `rhizo run --image`: a pinned
`python:3.13-slim`, which the host's Docker pulls and saves there first if the
file is missing. Every `cargo xtask` command takes
`--arch x86_64` (default) or `--arch aarch64` (frozen) right after `xtask`.

The feedback loop, fastest first:

| Command | Time | What |
|---|---|---|
| `cargo test -p <crate> <name>` | < 1 s | One host test |
| `cargo xtask check` | seconds | fmt, clippy (all crates), host tests, crate dependency rules. **Run after every edit.** |
| `cargo xtask test --only <step>` | seconds | One VM step: `boot`, `ktest` (192 MiB), `ktest-smp` (4 vCPUs, 192 MiB), `ktest-no-smap` (x86_64: hostile cells on CPUs without SMAP), `ktest-icount` (CPU time against the clock, under `-icount`), `ktest-node` (Node.js, with `RHIZO_NODE`), `ktest-bun` (Bun, with `RHIZO_BUN`), `ktest-packages` (numpy and requests, with `RHIZO_CPYTHON_SRC`), or a self-check such as `ktest-page-fault` |
| `cargo xtask test --affected` | seconds to ~1 min | Only the host test crates and VM steps the files changed against `origin/main` reach, through the crate table below (local loop only; CI runs everything) |
| `cargo xtask test` | ~1 min | Host tests, boot check, in-kernel tests, all self-checks |
| `cargo xtask ci` | minutes | Everything CI runs. **Run before pushing.** (`--part K/N`: one of `N` shares of the test steps, as CI's two runners do; `--no-host`: without the host tests, which `check` runs) |
| `cargo xtask bench` | minutes | Release boot benchmarks per VMM (`--env ci --check` gates; `--icount-only` for the instruction counts alone, as pull requests run) |
| `cargo xtask mutants` | long | Mutation testing (weekly in CI) |

- `cargo xtask test` builds every kernel first, then runs its steps at once
  on the host's CPUs and prints each step with its time; a failing step
  shows its console output. `RHIZO_JOBS=N` sets the CPUs it uses
  (`RHIZO_JOBS=1`: one step at a time, output live). Firecracker, Cloud
  Hypervisor and `--gdb` run one step at a time. `RHIZO_SHARDS=N` splits
  the in-kernel tests over `N` VMs (a failing VM's
  `reproduce` keeps the split).
- Add `--json` to `check`, `test`, `ci` or `bench` for one JSON object per
  line on stdout (`step`, `failure`, `data`, `summary`).
- Every failure prints `FAILED <kind>` with `where`, `expected`, `actual`,
  `hint` and an exact `reproduce` command. Start from `reproduce`.
- Property tests use a fixed seed (`.cargo/config.toml`); override with
  `PROPTEST_RNG_SEED`. Commit any `proptest-regressions/` file a failure
  creates.
- VMMs: AArch64 `qemu-virt` (default), x86_64 `qemu-microvm` (default) and
  `qemu-q35`; both `firecracker` and `cloud-hypervisor` (need KVM for the
  kernel's architecture). The kernel reads `console=` and `exit=` from its
  command line (PVH on x86_64, `/chosen/bootargs` on AArch64); `xtask` passes
  the right values. In-kernel tests and cell benchmarks also get a virtio-net
  card (QEMU user network, `ip=dhcp`; Firecracker and Cloud Hypervisor each
  on a tap device when `sudo -n` works) and a host TCP echo server
  (`echo=`). The card is virtio-mmio on `microvm`, Firecracker and `virt`
  (1 CPU), virtio-pci on `q35`, Cloud Hypervisor and `virt` (`ktest-smp`).
- CI (`.github/workflows/ci.yml`) runs by what a pull request touches:
  docs only (`docs/`, `openspec/`, `.agents/`, `*.md`, images) runs the
  `docs` job (specs, changed changes, Markdown links, images when they
  change); `cli/` alone adds the quick checks and the control plane, and
  `cli/page/` the `page` job (`bun run verify` there with Bun 1.5.0; commit
  `dist/`, which it compares);
  anything else runs everything at once, the tests on two
  runners (`ci --part`); a failing quick job (`cargo xtask check`)
  cancels the run. A draft code pull request runs only the quick checks; a
  `train-*` branch, which joins reviewed ones, runs everything, as main does
  every night. Pull requests are gated on instruction
  counts (`-icount`) only; timing benchmarks run on main and nightly
  (`bench.yml`) and open an issue when their gate fails. `ci-ok` is the
  check that sums up a run. A job that fails and then passes on a re-run
  of the same commit gets a `flaky:` issue (`flaky.yml`); fix the cause,
  never retry or skip it in the workflow (rule 9).
- Project skills (open Agent Skills format) live in `.agents/skills/`:
  `openspec-change`, `kernel-test`, `benchmarks`, `boot-debugging`.

## Working with many PRs

Several agents work at once; these rules keep merges cheap.

- **One open pull request at a time per hotspot.** The hotspots: the
  cell host's shared types (`Live`, `Shared` and `Host`, in
  `kernel/src/cell/{live,sched,host}.rs`), the snapshot format version,
  the control protocol version, `bench/baseline.json`,
  `docs/security.md`, and the files that collide most
  ([docs/working-method.md](docs/working-method.md)). Check open pull requests
  before starting on one.
  `kernel/src/cell/` and `kernel/src/tests/` hold one concern or test area
  per file: a new in-kernel test touches only its area's file.
- **One lane, one agent.** Open tasks are grouped by the files they touch
  (scheduler, memory, processes, control plane...), not by change; an agent
  does the tasks of its lane in order. Tasks that touch the same files go in
  one pull request when it stays reviewable (some 600 changed lines without
  tests); a design with no open question goes with its first code.
- **Push early.** A draft is pushed as soon as it builds and
  its own new test passes; its body says what is not done.
  GitHub runs the suites, not the shared machine. An agent does not wait for
  the result or the review: it goes on with its lane on top of its own
  branch. A finding that is no security hole nor a way to stop the kernel
  becomes an issue, not work.
- **Tried joined, before the review.** The coordinator joins the drafts that
  merge cleanly in a branch `train-<name>` with a draft pull request of its
  own, which runs every job once, while they are still being reviewed. What
  fails goes back to its agent; the others are tried again without it.
- **Joined small and often.** A finished change is joined the day it is
  finished, four at most in a group. While more than four finished changes
  wait, nobody starts a new task: joining them comes first.
- **The joined tree is tried here first.** Before it is pushed, it passes
  `cargo xtask check` and the steps `ktest` and `ktest-smp`: a run on GitHub is
  for what this machine cannot run.
- **Changes that need each other are a stack** of two to four pull requests,
  each based on the one below, merged from the bottom. Changes that do not
  are never stacked.
- **Conflicts go through Mergiraf first** (`mergiraf solve <file>`), which
  reads the syntax. What it solves is read and tried like any other change:
  it does not see that a function changed its meaning.
- **The code map is the coordinator's.** An agent writes in its pull request
  what its row should say; the coordinator edits the table once per group.
- **Merged only when reviewed and green.** Main then has exactly the tree
  that was tested. The review is as deep as the risk: whole for memory,
  isolation, permissions and the kernel's entry, exit and switch paths; the
  tests and the interfaces for the rest.
- **A test does not time the host.** A busy machine stops a VM for tens of
  milliseconds. Assert what the kernel did (a count), or a lower bound: no
  machine makes time shorter. Where only an upper bound shows it, run
  several rounds and ask for one in time, if the fault would delay each.
  Such a test runs beside busy loops before it is pushed
  (`.agents/skills/kernel-test`).
- **A failure is the code's until shown otherwise.** That it passed on a
  re-run shows nothing: a race does too. Reproduce it, or have the kernel
  count what happened, on the kind of machine that failed.
- **A failure of another change's test holds nobody twice.** It gets an
  issue and an owner, and the job one re-run.
- **A red timing run on main has an owner that day.** It is compared with
  the last green run of the same class of machine. "It is the machine" needs
  the same proof as "it is the code", and a baseline goes up only for a loss
  whose commit is known.
- **Reviewed weekly, looking outside too.** The coordinator measures the
  merges a day, the hours from the first push to the merge, the runs that
  failed and the files that collided; looks for what git, GitHub and other
  projects have now; tries what fits on this repository's own history; and
  writes the result, also of what is discarded, in
  [docs/working-method.md](docs/working-method.md).
- **Merge main only when GitHub reports a conflict**, not to keep a branch
  fresh: every merge restarts CI.
- **The coordinator merges in order** and re-runs CI only for pull requests
  that touch the same area as one just merged.
- **Version numbers are reserved before work starts:** the coordinator
  hands out snapshot-format and control-protocol versions, so two pull
  requests never take the same one.
- **Semantic conflicts after a merge** (both sides green, main broken) are
  fixed with a small follow-up patch, not by re-waking every agent.

## Code map

| Crate | Owns | May depend on (workspace) |
|---|---|---|
| `crates/rhizo-hal` | Hardware interfaces (traits: console, memory, TLB, device registers, network link, entropy, accelerator link), bounds without a branch for numbers a cell chooses (`index`), and host test doubles (an accelerator engine among them) | — |
| `crates/rhizo-core` | Boot reports, boot options, device-tree reader, ACPI MADT and MCFG reader, CPU selection, the spinlock behind kernel globals, exception reports (both architectures) and the Linux signals faults raise, the cycle counter's calibration against a reference read between two of its own reads (`clock`), ChaCha20 random generator, in-kernel test runner, the reader of the CPython agent's turns | `rhizo-hal` |
| `crates/rhizo-mm` | PVH memory map, frame allocator (with the 2 MiB blocks touched since they were reported to the host), page tables (`EntryFormat`: `X86_64`, `Aarch64`), copy-on-write that shares page tables (`cow`: `Frames` with reference counts, fork, copies with own tables, write resolution, parking a user half into a list of its entries and back), kernel heap (gives pages of free blocks back), the idle loop's periods of free-block reports (`quiet`) | `rhizo-hal` |
| `crates/rhizo-cell` | Cells as plain data (their threads: registers, identifiers, futex, sleep and descriptor waits), ELF loader and initial stack (static executables loaded once, started many; executables and interpreters mapped from file pages), which executables stay loaded, the records of a crew's processes (`procs`: parents, groups, sessions, ends until they are waited for), user-memory access, cell address spaces (anonymous mappings, mappings of given frames, teardown), quotas per cell (memory, CPU time, descriptors, sockets) and their metering, kernel memory included, with the reserve of memory limits left unused (`quota`), how often the cells of a domain may do what slows the whole machine (`rests`), signal state (actions, pending sets, the real-time queue, each thread's mask and alternate stack, the bounded table of notices between cells and the bounded set of signals held for suspended cells, `signals`), fixed-size records read a word at a time on every alignment (`words`), CPU profiles: the feature words a cell may see, the instruction-set tables and baselines of both architectures, the `CPUID` answer (`cpu`) | `rhizo-hal`, `rhizo-mm` |
| `crates/rhizo-fs` | A cell's in-memory file system: its tables (`lib.rs`), their limits and what they hold (`room.rs`), descriptors (`descriptors.rs`), names and directories (`names.rs`), reads and writes (`content.rs`), file blocks shared copy-on-write between forks, the memory asked for before a fork copies the rest it shares (`copies.rs`), views of another cell's subtree (snapshot copies, and volumes shared behind a lock the kernel gives), descriptors, pipes, event counters, `epoll` instances, cell handles' entries opened with `O_PATH`, socket descriptors and Unix socket names, the device files of `/dev` that every cell has and none holds (`dev.rs`), advisory locks on the cell's own files and between the cells that share a volume (`locks.rs`), the read-only `/run/rhizo` directory the kernel keeps (`chan/`, `cell/`, `accel/`, `inbox`, `kernel`, `approvals`, `generation`), snapshot views and live views' volumes (`view.rs`), a cell's own files as the host reads them (`outside.rs`), what the tables hold counted for the memory quota, encoding for snapshots; volumes on a disk (change `add-volumes`): the store's format with its checked decoding (`store/format.rs`), their file blocks in a cache of fixed size (`store/cache.rs`), commits and the requests they need (`store/commit.rs`), the last one written again before the first after an attach (`store/again.rs`), making, removing and attaching them (`store/attach.rs`), volumes that grow within their room (`Table::grow`, `Growth`) | `rhizo-hal` |
| `crates/rhizo-net` | The kernel's sockets: a loopback network per cell (TCP, UDP and Unix names keyed by network), Unix stream sockets, channel endpoints (`rhizo-cap`'s channels) as sequenced-packet sockets, each cell's inbox and the endpoints the kernel holds for a cell's observers, input, requests (its kernel endpoint) and accelerator sessions, the room of channels that ended, `smoltcp` (0BSD) on the network card for other addresses, readiness, options, change counter for waiting cells, egress policies and the host's deny floor checked on the card, network budgets on the card (token buckets per owner and connections open, `budget.rs`), card ports chosen at random and shown to no cell, fork and snapshot records; a host fuzzer of frames from the network (`hostile.rs`) | `rhizo-hal`, `rhizo-cap` |
| `crates/rhizo-virtio` | virtio-mmio (version 2) and modern virtio-pci transports (PCI functions, BARs, capabilities), split virtqueues, the network device, the socket device with one vsock stream (`vsock`: credit, resets, the gate that admits a connection by its secret), a balloon that only takes reports of free memory (`balloon`) and a disk whose requests are started and polled without a wait (`blk`), through `rhizo-hal` registers and memory | `rhizo-hal` |
| `crates/rhizo-abi` | Linux system calls of cells (dispatch and signals in `lib.rs`; their numbers in `calls.rs`, what they ask of the kernel in `services.rs`, what they count in `count.rs`, memory calls in `maps.rs`, system and time calls in `system.rs`), files through the cell's `rhizo-fs`, long reads of its devices in parts (`devices.rs`), file mappings (copies of the cell's own, but for the published pages the page cache shares by content), starting a program from the cell's files (`exec`, `PT_INTERP`), `/proc/self/exe` and `/proc/self/maps` (`proc`), threads (`clone`, `clone3`, futexes), pipes, `poll`/`select`/`epoll`, sockets through `rhizo-net`, channel endpoints as `SOCK_SEQPACKET` sockets with handles moved as `SCM_RIGHTS` through `rhizo-cap`'s grants, accelerator sessions opened on `/run/rhizo/accel/<label>` within the handle's `accel.sessions`, signals between cells (`kill`, `tgkill`, `pidfd_send_signal`) as notices the kernel posts, signals (`signals.rs`: their calls, delivery to handlers and `rt_sigreturn`; `signals/frame.rs`: Linux's signal frames on both architectures), `EFAULT`/`ENOSYS`, scheduling outcomes (yield, block, exit) | `rhizo-hal`, `rhizo-mm`, `rhizo-cell`, `rhizo-fs`, `rhizo-net`, `rhizo-cap` |
| `crates/rhizo-snapshot` | Snapshot format of a suspended cell (versioned, little endian, threads, files and sockets sections), capture from and restore into a page table; frames shared with other holders referred to instead of copied, exported bytes that stand alone; the tree section (version 11), the handles section (version 12), views in the files and handles sections (version 13), the module policy (version 14), model sessions at the end of the handles section (version 15) and the turns and answers waiting on them (version 17), the cell's CPU profile and the features it allowed at the end of the tree section (version 18), the ids of a tracked save before it and the clean mark of page records, which no export writes, with diff exports writing clean pages as base records (version 19), volumes on disk, what is open on them and calls in progress (version 20), the peers of connected datagram sockets and refused connections (version 21), a cell's signal state and timer (`signals.rs`, version 22), bundles of a subtree (`bundle.rs`), and the upgrades from versions 10 to 21, one step each | `rhizo-hal`, `rhizo-mm`, `rhizo-cell`, `rhizo-fs`, `rhizo-net`, `rhizo-cap` |
| `crates/rhizo-sched` | Run queues (one per CPU, stealing, balancing), sleep list, waiting set and time slice (time and CPU passed in, never read); cells whose threads run on several CPUs (`Gangs`); the tables of cells that walks over a subtree stopped (`Stopped`); address-space tag pool | — |
| `crates/rhizo-cap` | The cell hierarchy as plain data: the ownership tree (domains, numbers within a domain, authority, re-parenting, promotion, cascade), budgets carved from the parent, what reserved roots hold for admission, egress policies with their order and intersection, handles as grants (rights, derivation, transfer, revocation, the exposure check, live views among their objects), channels' bounded queues and the room they reserve, accelerator handles with their models and budgets, the bounds of the hierarchy; module policies (`modules`: budget, entries, approver, their order and intersection) | — |
| `crates/rhizo-accel` | The accelerator protocol (change `add-accelerators`): frames between the kernel and the accelerator broker with checked decoding, the sessions of one accelerator handle with rights that only shrink and budgets carved from the handle's, the bytes a broker hashes into a model fingerprint, the engine-neutral KV block (checked decoding, split and join) and the index that shares blocks by content within a domain, never across (`kv.rs`), the routing of hosted-model sessions by fork family with cache breakpoints and lifetimes (`routing.rs`), a session's turns and answers as a cell writes and reads them (`turn.rs`), the proof both ends of the link give on each connection (`greet.rs`) | `rhizo-core` |
| `crates/rhizo-prof` | Cost accounting: where a CPU's time goes, in exclusive parts and per system call (ticks passed in, never read), and the breakdown lines the benchmarks print | — |
| `kernel` | Platform code (`src/arch/aarch64`, `src/arch/x86_64`) and wiring; the cell host (`src/cell.rs`, one concern per file under `src/cell/`): the host and its run loop (`host.rs`), what it asks of one cell (`ops.rs`), the scheduler loop (`sched.rs`), threads switching inside a cell's slice and the CPU quota (`slice.rs`), threads of one cell on several CPUs (`gang.rs`: gangs, the cell lock, x86_64 TLB shootdowns), page faults (`fault.rs`), signal delivery on the slow paths, the AArch64 signal return page, and the notices between cells the host posts, those for suspended cells held until their resume (`signals.rs`), FP/SIMD switching (`fp.rs`), frames and memory quotas (`frames.rs`), the kernel's sockets (`sockets.rs`), connections from the host into cells (`inbound.rs`), executables kept loaded (`image.rs`), the page cache (`pages.rs`), suspend, resume, fork and templates (`snapshot.rs`, `snapshot/{restore,copy}.rs`), the ownership tree of the host's cells (`tree.rs`, `tree/{admit,restored,operate}.rs`), the module table, the `add` request and its approvals (`modules.rs`), cell handles (`handles.rs`: the grant table beside the tree and what system calls reach of them, host grants, control handles, a cell's input and observers), what handles become across suspend, resume, copies and bundles (`held.rs`), a cell's requests on its kernel endpoint (`asks.rs`), the children it asks for (`children.rs`), accelerator handles, the link to the accelerator broker and the KV blocks of suspended cells kept by domain (`accel.rs`), the host's grants of views and their volumes (`views.rs`), the store on the disk and the volumes attached from it, with the memory set aside for them (`volumes.rs`), CPU profiles: the feature sets cells see and the profile set at `run` (`cpu.rs`), how they share the CPUs by weight (`shares.rs`), what each cell uses (`usage.rs`), snapshot transfers (`transfer.rs`), the cell benchmarks (`bench.rs`, `bench/`); KPTI on x86_64 (`src/arch/x86_64/{cpu,user}.rs`); the network card (`src/wire.rs`); the disk (`src/disk.rs`); free page reporting through the balloon device (`src/balloon.rs`); secondary CPUs' stacks, idle loop and mailboxes (`src/smp.rs`); cost accounting hooks (`src/cost.rs`, feature `profile`); the control kernel's table of cells and request loop (`src/control.rs`, feature `control`; what each request does in `src/control/apply.rs`, suspends, resumes, saves and loads in `src/control/snapshots.rs`, output and cells that end in `src/control/watch.rs`, its tree requests in `src/control/tree.rs`, its host grants in `src/control/grants.rs`, what each cell uses in `src/control/usage.rs`, connections to published ports and their room in the channel in `src/control/publish.rs`, its signals from the host in `src/control/signals.rs`, volumes and the requests that wait for the store's disk in `src/control/volumes.rs`, a cell's files for the host in `src/control/files.rs`) and its vsock channel (`src/vsock.rs`); the audit ring every CPU records denials into (`src/audit.rs`); kernels embedding Node.js (feature `node`) or the PyPI packages (feature `packages`), for their tests and benchmarks only; shared in-kernel tests (`src/tests.rs`: the order of the areas and the self-checks; each area's tests and its `ALL` list in `src/tests/<area>.rs`) | `rhizo-hal`, `rhizo-core`, `rhizo-mm`, `rhizo-cell`, `rhizo-abi`, `rhizo-sched`, `rhizo-snapshot`, `rhizo-fs`, `rhizo-net`, `rhizo-virtio`, `rhizo-prof`, `rhizo-control`, `rhizo-cap`, `rhizo-accel` |
| `cells` | Test programs run as cells: `no_std` Rust static executables (`src/bin`; `wasm` embeds the `wasmi` interpreter and a module assembled from `wasm/tool.wat`) and real C programs linked statically with the system glibc (`c/`, built by `xtask` with the native gcc or `aarch64-linux-gnu-gcc`/`x86_64-linux-gnu-gcc` when cross-building), and dynamically linked (`c/dynamic`); scripts for CPython (`python/`) and Node.js (`node/`); expectations in `cells/expected.rs`, also checked natively on a Linux host | — |
| `crates/rhizo-control` | The control protocol between the host and a control kernel: frames (versioned, length-prefixed, with a request identifier) told apart from console text, requests and replies (version 4: placement and operations in the cell tree; version 5: the operator's approvals of modules and a CPU set on `reparent`; version 6: accelerators registered, listed, granted at `run` and bound at `load`, the lockfiles cells ask for modules with, a CPU profile in `run`'s flags byte, and a cell's own network budget and deadline on `limits`; version 7: tracked and diff saves and the export id in their reply; version 8: lists in parts, `part.rs`; version 9: `unwatch`, the end of a client's watches; version 10: signals from the host and the signal that ended a cell; version 11: the key of the accelerator broker in `accel`; version 12: all that an approval grants, and its answer naming it; version 13: a rule that opens the deny floor for the cells that hold it; version 14: whether a scope may save, and the rights of a binding; version 15: connections to published ports; version 16: volumes; version 17: what each cell uses; version 18: volumes that grow; version 19: images that stay loaded, runs from their files, and a run's budgets; version 20: a cell's files, read by the host; the host speaks 19 and 20), checked decoding; a cell's requests on its kernel endpoint and the kernel's replies, one frame per message, handles named by their place in the message or their `/run/rhizo` entry, and the approval requests the kernel sends an approving parent (`cell.rs`); audit records and the kernel's 64 KiB ring for them, with folded denials and host signals, and drop counts (`audit.rs`) | — |
| `xtask` | Developer tooling (host only), a library with a thin binary; builds the static CPython cell and encodes its files (`cpython.rs`); packs the dynamically linked programs and Node.js (downloaded by `tools.rs`) with their interpreter and libraries (`dynamic.rs`); builds the dynamically linked CPython and installs pinned wheels from PyPI (numpy, requests) into the packages cell's files (`packages.rs`); drives a control kernel over its vsock or its serial line (`control.rs`; the link, transfers, benchmarks and each part of the `control` step in `control/`); downloads and starts llama.cpp's `llama-server` on a tiny model (`tools.rs`); starts `rhizo accel serve` with its fake engine for the kernel's tests (`accel=`, `hostnet.rs`); a fake hosted-model API with a provider's prefix cache and its counts (`fake_api.rs`); and times the broker called directly for `accel.token_rtt_us` | `rhizo-fs`, `rhizo-control`, `rhizo-accel` |
| `cli` (`rhizo-cli`) | `rhizo`, the control plane's command-line tool (host only, Linux): `up` (VM, the deny floor it gives the kernel, and background server relaying a Unix socket to the control kernel (a queue for each client, `peer.rs`), ending a gone client's watches and holding the output it missed, `watch.rs`), `run` with templates, placement in the cell tree and a CPU profile (`--cpu-profile`), `ps` (`--tree`), `stats` (what each cell uses, `stats.rs`), `volume` (`create`, `ls`, `rm`) and the store of `up --store`, which one VM uses at a time (`volume.rs`), `fork`, `suspend`, `resume`, `attach`, `kill`, `reparent` (`--cpus`), `policy`, `grant`, `revoke`, `grants`, `approvals`, `approve`, `deny`, `scope`, `audit` (`tail`, `verify`), `snapshot upgrade`, `module` (`load`, `list`, `check`, `unload`, `resign`; `build`, which runs builder cells twice through the proxy, `build.rs`; `review`, which reads a module's files from its snapshot, and `approve`, `review.rs`; `request`, the lockfiles cells asked for), `proxy` (the package proxy of builder cells: a lockfile's pinned files only, from the configured index over verified TLS, `proxy.rs`), `accel ls`, `accel serve` (the accelerator broker: `rhizo-accel`'s frames on a `fake` engine, on `llama-server` over HTTP, or on a hosted model's API as the `model` gateway with keys kept on the host (`accel/api.rs`), and models' fingerprints from GGUF files, `accel.rs`), `down`; `up`'s report of the host and of what the kernel does not see of the CPU (`hostcheck.rs`), `up --accelerator`, `run --accel` and `load --bind-accel` (handles on accelerators); the server's side of published ports: listening, windows and resets (`publish.rs`); container images (`image.rs`): their layers to a tree in memory, every bound checked while reading (`image/{tar,layers}.rs`), saved images (`image/saved.rs`), the template of a cell made from one (`image/start.rs`), and `run --image`, which starts it (`image/run.rs`); speaks control protocols 17 and 18; the hash-chained audit log (`audit.rs`) | `rhizo-control`, `rhizo-core`, `xtask`, `rhizo-snapshot`, `rhizo-accel`, `rhizo-hal`, `rhizo-fs`, `rhizo-cell`, `rhizo-abi`, `rhizo-mm` |

Planned crates are created by the milestone that adds their code, not
before.

Rules, checked by `cargo xtask check` (`xtask/src/deps.rs`): no cycles;
`rhizo-hal` depends on nothing; only `kernel` contains platform code
(assembly, ports, control registers), but for the few instructions of
`rhizo_hal::index`, which work on registers alone; library crates never depend on
`kernel`. A new crate adds its row to `xtask/src/deps.rs` and to this table in
the same pull request. Prefer putting logic in a library crate so it is
tested on the host.

The `arch` interface (`kernel/src/arch/mod.rs` lists it) is the only thing
shared kernel code may use: `boot`, `platform`, `console`, `power`, `cpu`,
`timer`, `tests`, and, compiled only in builds that run cells, `user`
(entering and leaving cell code, address-space tags, KPTI), `irq` (the
preemption timer and the wake-up between CPUs; interrupts arrive only
while cell code runs or a CPU idles), `random` (the CPU's hardware
random source, as `rhizo_hal::Entropy`), `smp` (starting the other CPUs,
waking them, idling) and `pmu` (performance counters: retired
instructions and core cycles, where the guest has them). `cpu::index()` is
the running CPU's number (0 for the
boot CPU). Anything instruction-set specific (assembly, system
registers, ports, MMIO registers, entry encodings) goes behind it. New arch
hooks are written for x86_64 only. Tests that need architecture details go in
`arch/<cpu>/tests.rs`.

Memory layout, the same on both architectures (see
`openspec/specs/virtual-memory`):

- Lower half (`0x0000_…`): the running cell (image at its link address,
  anonymous mappings from `0x0000_4000_0000_0000`, stack below
  `0x0000_7fff_ffff_f000`); empty while no cell runs. `0x0000_7f00_0000_0000`
  to `0x0000_7f80_0000_0000` (`rhizo_cell::KV_BASE..KV_END`) holds a
  suspended cell's model KV in its snapshot only: never handed out by
  `mmap`, dropped before the cell runs again.
- `0xffff_8000_0000_0000 + phys`: direct map of RAM (RW, NX). Access physical
  memory only through `PhysicalMemory` (kernel: `memory::DirectMap`).
- `0xffff_ffff_8000_0000 + phys`: kernel image with W^X; the page under the
  kernel stack is an unmapped guard page.
- `0xffff_9000_0000_0000` (512 GiB, builds that run cells): large kernel
  heap allocations mapped from single frames when no contiguous run is
  free; addresses never reused.
- `0xffff_ffff_c000_0000 + n * 128 KiB`: stacks of secondary CPU `n`
  (kernel, exception, double fault), each above an unmapped guard page.
- AArch64 only: `0xffff_c000_0000_0000 + phys` is a device-memory window
  for MMIO (the UART); the kernel half lives in `TTBR1_EL1`, and `TTBR0_EL1`
  (cells) is an empty table.
- Kernel globals use `sync::Global`: a spinlock across CPUs (the kernel
  runs with interrupts masked); the same CPU taking it twice panics.
- Per-CPU data: `TPIDR_EL1` on AArch64; the kernel GS base on x86_64,
  swapped with `SWAPGS` around cell code (never load GS in the kernel).

The kernel crate only builds for `aarch64-unknown-none-softfloat` and
`x86_64-unknown-none`; plain `cargo` commands skip it (it is not a default
workspace member). Use `cargo xtask` for it.

## Tool-specific files

Do not commit configuration that only one AI tool understands (for example
`CLAUDE.md`, `.claude/`, `.cursor/`, `.gemini/`, generated OpenSpec slash
commands). They are listed in `.gitignore`. This file is the single shared
source of instructions.
