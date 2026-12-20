# Rhizo against Firecracker snapshots

Agent sandboxes today mostly run as one Firecracker microVM per agent.
The VM is paused and snapshotted to a file, and restored into a new
Firecracker process to resume or to fork. Rhizo claims that creating,
suspending, resuming and forking the same environment natively, as a
cell, is much cheaper in time and in memory. This page measures that
claim on the same agent, on the same machine, in the same run, and
reports where it holds and where it does not.

The method is specified in
[`openspec/changes/add-vm-comparison`](../openspec/changes/add-vm-comparison/)
(spec `comparisons` once archived). The tooling is `cargo xtask compare` and
[`.github/workflows/compare.yml`](../.github/workflows/compare.yml). The
workflow runs weekly and on demand, is not a gate, and never touches
`bench/baseline.json`.

## Method

**One agent, unchanged on both sides.**
[`cells/c/agent_state.c`](../cells/c/agent_state.c) is a static glibc
program. It writes every word of N MiB of state and prints `agent-ready`.
It then answers each line on its standard input with a digest that reads
one word of every page of its state, and writes one byte of the state, as
a request changes an agent's memory. The same binary is a Rhizo cell and
the `/init` of a Linux guest. Every answer on both sides must carry the
same digest, so a resumed or copied agent has all of its state back. The
run fails otherwise. Measured at 16 MiB and 128 MiB.

**The same machine shape.** Every VM has 1 vCPU and 512 MiB of memory: the
Rhizo VM, which holds every cell, and each Firecracker VM, which holds one
agent. Both run under the same Firecracker binary (v1.15.1) on the same
runner. The Linux guest is Firecracker's CI kernel (6.1.155), downloaded
at run time and checked against its SHA-256. It is a test fixture only,
never committed.

**The operations.**

| Operation | Rhizo | Firecracker |
|---|---|---|
| Cold start until the answer | spawn a cell, wait for `agent-ready`, one request, its answer | launch Firecracker with a config file, boot Linux, same three steps |
| One request | a request to a running agent | the same, over the serial console |
| Suspend | `Host::suspend` | `PATCH /vm Paused` and `PUT /snapshot/create` (full) |
| Diff snapshot | (none) | on boots with dirty-page tracking: full snapshot, resume, one request, pause, diff snapshot |
| Resume until the answer | `Host::resume` (lazy), one request | a new Firecracker process, `PUT /snapshot/load` (`File` backend, `resume_vm`), one request |
| Fork N (1, 10, 100) until all answered | N copies of a frozen template, one after the other | N restores of one snapshot, one after the other, all kept running |
| Host memory per instance at N | the Rhizo VM's PSS divided by N | the summed PSS of the N Firecracker processes divided by N |

Rhizo is timed inside its VM with the kernel's counter. Firecracker is
timed on the host, from just before its process starts (or the API request
leaves) to the answer read from its output. A request reaches the agent on
its standard input: the cell's host input pipe in Rhizo, and the emulated
UART in Firecracker, one VM exit per byte. The "one request" row shows
what that path costs.

## Results

Run [50690415776](https://github.com/davidsalvat/rhizo/actions/runs/50690415776)
on commit `d834e42`, 2026-12-20, GitHub-hosted `ubuntu-24.04`, runner
class `intel-xeon-platinum-8573c` (4 CPUs, KVM). Each cell of the tables
reads: median (90th percentile, number of samples).
- Rhizo: 3 boots per state size, 7 samples of each operation per boot,
  forks once per boot.
- Firecracker: 7 boots and 7 restores per state size, 3 requests per
  boot, 3 diff snapshots, 3 rounds of forks.

### 16 MiB of state

| Operation | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|
| Cold start until the answer | 1.9 ms (4.0 ms, 21) | 218.0 ms (227.6 ms, 7) | 113× |
| One request to a running agent | 27 µs (27 µs, 21) | 1.0 ms (1.1 ms, 21) | 38× |
| Suspend (full snapshot) | 2.3 ms (19.6 ms, 21) | 2,292 ms (3,085 ms, 7) | 990× |
| Diff snapshot after one request | — | 8.9 ms (22.0 ms, 3) | — |
| Snapshot size | 16.2 MiB | 512.0 MiB | 32× |
| Diff snapshot size | — | 523 KiB (531 KiB, 3) | — |
| Resume until the answer | 1.3 ms (1.9 ms, 21) | 50.0 ms (57.4 ms, 7) | 38× |
| Fork 1 until it answered | 4.9 ms (5.1 ms, 3) | 51.0 ms (55.6 ms, 3) | 10× |
| Fork 10 until all answered | 41.4 ms (42.0 ms, 3) | 517 ms (519 ms, 3) | 12× |
| Fork 100 until all answered | 396 ms (401 ms, 3) | 5,499 ms (5,562 ms, 3) | 14× |
| Host memory per instance at 1 | 30.8 MiB | 29.7 MiB | 1.0× |
| Host memory per instance at 10 | 4.9 MiB | 4.6 MiB | 0.9× |
| Host memory per instance at 100 | 2.3 MiB | 2.1 MiB | 0.9× |
| Kernel memory per cell (1, 10, 100) | 2.1 MiB | — | — |
| Rhizo VM boot, once per machine | 10.9 ms (14.7 ms, 3) | — | — |

### 128 MiB of state

| Operation | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|
| Cold start until the answer | 30.4 ms (30.8 ms, 21) | 524.6 ms (530.4 ms, 7) | 17× |
| One request to a running agent | 207 µs (267 µs, 21) | 1.3 ms (1.6 ms, 21) | 6.1× |
| Suspend (full snapshot) | 46.3 ms (166.2 ms, 21) | 2,259 ms (2,947 ms, 7) | 49× |
| Diff snapshot after one request | — | 7.2 ms (7.4 ms, 3) | — |
| Snapshot size | 128.2 MiB | 512.0 MiB | 4.0× |
| Diff snapshot size | — | 1.2 MiB (1.2 MiB, 3) | — |
| Resume until the answer | 18.8 ms (19.2 ms, 21) | 300.5 ms (306.7 ms, 7) | 16× |
| Fork 1 until it answered | 5.2 ms (5.3 ms, 3) | 302 ms (309 ms, 3) | 58× |
| Fork 10 until all answered | 42.8 ms (51.9 ms, 3) | 3,016 ms (3,062 ms, 3) | 70× |
| Fork 100 until all answered | 416 ms (426 ms, 3) | 30,233 ms (30,600 ms, 3) | 73× |
| Host memory per instance at 1 | 142.9 MiB | 147.0 MiB | 1.0× |
| Host memory per instance at 10 | 16.1 MiB | 16.5 MiB | 1.0× |
| Host memory per instance at 100 | 3.5 MiB | 3.5 MiB | 1.0× |
| Kernel memory per cell (1, 10, 100) | 2.1 MiB | — | — |
| Rhizo VM boot, once per machine | 11.7 ms (12.1 ms, 3) | — | — |

## Reading

### Where Rhizo wins

- **Time, everywhere a whole VM is involved.** Cold start is 17 to 113
  times faster. Booting Linux is most of Firecracker's 218 ms at 16 MiB. Resuming until the agent answers is 16 to 38 times faster. A copy
  until it answers is 10 to 73 times faster.
- **Cost that does not grow with the state.** A Rhizo copy costs about
  5 ms whether the agent holds 16 or 128 MiB. A Firecracker restore grows
  from 51 to 302 ms, because the guest faults its state back from the
  memory file page by page when the agent reads it. Design D7 makes every
  answer read every page on purpose: a lazy restore that never touches
  its memory would look free until the agent works.
- **Full suspend.** 2.3 and 46 ms against about 2.3 s. Firecracker's full
  snapshot writes the whole 512 MiB of guest memory whatever the agent
  holds. Rhizo's snapshot is the cell's own memory (16.2 and 128.2 MiB).

### Where Rhizo loses or ties

- **Memory per instance: a tie, not a win.** At 100 copies both sides cost
  about 2.1 to 2.3 MiB per agent with 16 MiB of state, and 3.5 MiB with
  128 MiB. Rhizo is slightly larger at 16 MiB. The shared state counts once
  on both sides: copy-on-write frames in Rhizo, the page cache behind the
  privately mapped memory file in Firecracker. What is left is the
  per-agent private memory:
  - Firecracker: about 1.8 to 2.1 MiB, the Linux guest's own writes
    after the restore and Firecracker's process. This is fitted from the
    PSS at 1, 10 and 100 copies.
  - Rhizo: 2.1 MiB, almost entirely one copy-on-write of a 2 MiB large
    page. The agent's one written byte lies in a large page, and Rhizo
    copies large pages whole (`crates/rhizo-mm/src/cow.rs`). Measured
    under QEMU while building this comparison: 4 to 8 KiB to spawn a
    copy, then 2 MiB plus 16 KiB for its first answer.

  This run does not support the claim that Rhizo packs many more agents
  per machine than Firecracker. Rhizo could get there by splitting a large
  page on its first copy-on-write and copying only the 4 KiB page
  written. That is an estimate, not a measurement, and a change of its own.
- **Incremental snapshots.** Firecracker's diff snapshot, with dirty-page
  tracking on, takes 7 to 9 ms and holds 0.5 to 1.2 MiB. Rhizo has no
  incremental suspend: it writes the whole cell every time. At 128 MiB
  that is 46 ms and 128 MiB, six times slower and a hundred times larger
  than Firecracker's diff. A diff must be merged into its base before a
  restore, which this comparison does not time.
- **A copy is slower than a cold start at 16 MiB.** A copy takes 4.9 ms
  against 1.9 ms for a cold start, so forking does not pay for a small
  agent. The likely cause is the same 2 MiB copy-on-write, onto guest
  memory the host has not backed yet. It is not measured separately.
- **Spread of Rhizo's suspend.** The 90th percentile is 8 times the median
  at 16 MiB (19.6 against 2.3 ms) and 3.6 times at 128 MiB. The likely
  cause, not verified: the first samples of a boot grow the kernel heap
  into memory the host has not backed yet.

### What to keep in mind

- **The serial console costs Firecracker about 1 ms per request** (the
  "one request" row). A vsock or network channel would be faster. It is
  included in Firecracker's resume and fork rows, and is small next to
  them.
- **512 MiB of guest memory penalizes Firecracker's full snapshot**, which
  is proportional to the VM's memory, not to the agent's. A VM sized to
  its agent would write less; a diff snapshot avoids most of it.
- **Rhizo's cold start and resume reuse guest memory the host already
  backs.** Earlier steps of the same boot touched it. Each Firecracker VM
  faults its memory in from the host for the first time. A fresh Rhizo VM
  pays that once per machine, not once per agent.
- **Sequential copies.** A 1-vCPU Rhizo VM cannot run copies in parallel,
  and launching Firecracker processes at once would measure the host's
  spare cores. With 4 host cores, Firecracker's fork rows could fall by
  up to about four times (an estimate), and a Rhizo VM with 4 vCPUs could
  gain too. Both are later tasks.
- **Snapshots in the page cache.** No `fsync`; the first restore after a
  snapshot is dropped. A restore from a cold disk is slower for
  Firecracker and is not measured.
- **One run on a shared runner**, with small sample counts for the fork
  and memory rows. Ratios of 10× and more are robust to that; the memory
  tie (0.9 to 1.0×) is within what another run could move.
- **Not yet measured:** gVisor checkpoint and restore, a CPython agent,
  AArch64, parallel restores, and a Rhizo snapshot exported to a file
  (tasks 7.1 to 7.4 of the change).

## Reproducing

On an x86_64 Linux host with KVM:

```
cargo xtask --arch x86_64 compare --output compare-results.json
```

It writes `compare-results.json` (the shape of `bench`'s results, with the
runner) and `compare-results.md` (these tables). `--runs`, `--mib` and
`--vmm` change the Rhizo boots and Firecracker fork rounds, the state
sizes, and the VMM of the Rhizo VM. On GitHub, run the `compare` workflow
from the Actions tab; its `compare-results` artifact holds both files.
