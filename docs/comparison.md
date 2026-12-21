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
| Diff snapshot | suspend, resume (lazy), one request, then the second `Host::suspend` timed; its size is that snapshot's heap bytes | on boots with dirty-page tracking: full snapshot, resume, one request, pause, diff snapshot |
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

Run [50753062780](https://github.com/davidsalvat/rhizo/actions/runs/50753062780)
on commit `da24ba3`, 2026-12-21, GitHub-hosted `ubuntu-24.04`, runner
class `amd-epyc-9v45-96-core-processor` (4 CPUs, KVM). It is the first
run after change `incremental-suspend`. A suspend now moves the cell's
frames into its snapshot instead of copying them, and a resume gives
them back. Each cell of the tables reads: median (90th percentile,
number of samples).
- Rhizo: 3 boots per state size, 7 samples of each operation per boot,
  forks once per boot.
- Firecracker: 7 boots and 7 restores per state size, 3 requests per
  boot, 3 diff snapshots, 3 rounds of forks.

The previous run,
[50716273851](https://github.com/davidsalvat/rhizo/actions/runs/50716273851)
(commit `5ea52c1`, runner class `amd-epyc-9v74-80-core-processor`), came
before that change. It ran on another class of machine. Only figures that
do not depend on the machine compare across the two runs (memory and
snapshot sizes), or figures that moved by far more than a machine could
move them (suspend and resume).

### 16 MiB of state

| Operation | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|
| Cold start until the answer | 907 µs (1.5 ms, 21) | 192.9 ms (195.3 ms, 7) | 213× |
| One request to a running agent | 23 µs (24 µs, 21) | 787 µs (993 µs, 21) | 34× |
| Suspend (full snapshot) | 18 µs (120 µs, 21) | 2,543 ms (3,520 ms, 7) | about 141,000× |
| Diff snapshot after one request | 17 µs (17 µs, 21) | 15.6 ms (34.2 ms, 3) | 935× |
| Snapshot size | 16.8 MiB | 512.0 MiB | 30× |
| Diff snapshot size | 6 KiB | 534 KiB (1.0 MiB, 3) | 83× |
| Resume until the answer | 39 µs (118 µs, 21) | 50.0 ms (51.0 ms, 7) | 1,274× |
| Fork 1 until it answered | 420 µs (432 µs, 3) | 49.3 ms (51.9 ms, 3) | 117× |
| Fork 10 until all answered | 1.7 ms (1.7 ms, 3) | 479 ms (551 ms, 3) | 288× |
| Fork 100 until all answered | 15.2 ms (15.2 ms, 3) | 5,036 ms (5,204 ms, 3) | 332× |
| Host memory per instance at 1 | 29.0 MiB | 29.5 MiB | 1.0× |
| Host memory per instance at 10 | 3.0 MiB | 4.0 MiB | 1.4× |
| Host memory per instance at 100 | 358 KiB | 2.1 MiB | 6.0× |
| Kernel memory per cell at 1, 10, 100 | 72, 63, 63 KiB | — | — |
| Rhizo VM boot, once per machine | 10.2 ms (10.8 ms, 3) | — | — |

### 128 MiB of state

| Operation | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|
| Cold start until the answer | 10.2 ms (10.4 ms, 21) | 518.7 ms (525.7 ms, 7) | 51× |
| One request to a running agent | 238 µs (293 µs, 21) | 1.2 ms (1.3 ms, 21) | 4.9× |
| Suspend (full snapshot) | 24 µs (145 µs, 21) | 2,460 ms (3,010 ms, 7) | about 101,000× |
| Diff snapshot after one request | 23 µs (23 µs, 21) | 4.4 ms (41.5 ms, 3) | 194× |
| Snapshot size | 128.8 MiB | 512.0 MiB | 4.0× |
| Diff snapshot size | 8 KiB | 1.2 MiB (1.2 MiB, 3) | 162× |
| Resume until the answer | 316 µs (421 µs, 21) | 325.9 ms (345.4 ms, 7) | 1,031× |
| Fork 1 until it answered | 919 µs (2.3 ms, 3) | 321 ms (328 ms, 3) | 350× |
| Fork 10 until all answered | 4.2 ms (10.5 ms, 3) | 3,246 ms (3,291 ms, 3) | 781× |
| Fork 100 until all answered | 38.0 ms (39.4 ms, 3) | 32,256 ms (32,966 ms, 3) | 849× |
| Host memory per instance at 1 | 141.0 MiB | 147.0 MiB | 1.0× |
| Host memory per instance at 10 | 14.2 MiB | 16.5 MiB | 1.2× |
| Host memory per instance at 100 | 1.5 MiB | 3.5 MiB | 2.4× |
| Kernel memory per cell at 1, 10, 100 | 132, 69, 63 KiB | — | — |
| Rhizo VM boot, once per machine | 9.4 ms (11.5 ms, 3) | — | — |

## Reading

### Where Rhizo wins

- **Time, everywhere a whole VM is involved.** Cold start is 51 to 213
  times faster. Booting Linux is most of Firecracker's 193 ms at 16 MiB.
  A copy until it answers is 117 to 849 times faster.
- **Suspend and resume, since change `incremental-suspend`.**
  - **Suspend.** Rhizo's suspend takes 18 and 24 µs. Before the change
    it took 2.0 and 14.9 ms, in the previous run. It moves the cell's
    frames into the snapshot instead of copying them, so its time hardly
    depends on the state.
  - **Resume until the answer.** It takes 39 and 316 µs, 1,031 to 1,274
    times faster than Firecracker. Before the change it took 1.5 and
    12.4 ms. Frames come back without a copy on the first touch, and
    the answer reads every page.
- **The diff row, now with Rhizo's column.** Rhizo's second suspend,
  after one request, takes 17 and 23 µs. Firecracker's diff snapshot
  takes 15.6 and 4.4 ms. Rhizo's diff size is 6 and 8 KiB: its records
  and sections, every page staying in a frame. Firecracker's diff is 534
  KiB and 1.2 MiB. See "What to keep in mind" for what the two hold.
- **Copies, in time and in memory.** A Rhizo copy writes one byte of
  its state per request, and pays one 4 KiB page for it (change
  `cow-small-pages`; `cell.large_write_bytes` in `bench/README.md` is
  36 KiB for such a copy).
  - Kernel memory per cell is 63 KiB at 100 copies, the same as in the
    previous run. That figure does not depend on the machine.
  - Host memory per instance at 100 copies is 6.0 times smaller than
    Firecracker's at 16 MiB of state (358 KiB against 2.1 MiB), and 2.4
    times smaller at 128 MiB (1.5 against 3.5 MiB). Both sides count the
    shared state once, so 1/100 of it is in each figure (0.16 and
    1.28 MiB).
  - What is left per copy: about 0.2 MiB for Rhizo (its 63 KiB of kernel
    memory, the pages it wrote, and 1/100 of the VM's own memory), and
    about 1.9 to 2.2 MiB for Firecracker (the guest's own writes after
    the restore, and Firecracker's process).

  These per-copy figures are estimated from the rows above, not
  measured apart.
- **A copy is cheaper than a cold start.** At 16 MiB a copy answers in
  420 µs against 907 µs for a cold start.
- **Cost that hardly grows with the state.** A Rhizo copy costs 0.42 ms
  at 16 MiB and 0.92 ms at 128 MiB. A Firecracker restore grows from 49 to
  321 ms, because the guest faults its state back from the memory file
  page by page when the agent reads it. Design D7 makes every answer read
  every page on purpose: a lazy restore that never touches its memory
  would look free until the agent works.

### Where Rhizo loses or ties

- **Memory with a single instance: a tie.** At one copy both sides hold
  the agent's whole state once (29.0 against 29.5 MiB at 16 MiB, 141.0
  against 147.0 MiB at 128 MiB). Rhizo's advantage grows with the number
  of copies; at 10 copies it is only 1.2 to 1.4 times.
- **A suspended Rhizo cell keeps its memory.** Since the change, a
  suspended cell's frames stay in the Rhizo VM, held by its snapshot and
  counted against its quota. A paused Firecracker VM whose snapshot is
  on disk can exit and give its memory back to the host. Rhizo gives a
  suspended cell's memory back only when the snapshot is exported to a
  file and dropped. Export copies every page, like the full suspend
  before the change, and this comparison does not time it.
- **No diff on disk.** Firecracker's diff is a file, merged into its
  base before a restore. Rhizo's second snapshot is in kernel memory. An
  export of only what changed since an earlier export is a later change
  (snapshot format version 20).
- **Spread of Rhizo's suspend.** The 90th percentile is 6 to 7 times the
  median (120 against 18 µs at 16 MiB, 145 against 24 µs at 128 MiB).
  Before the change it was 18 to 20 times, in milliseconds. The cause
  of that tail was measured on the diagnostic branch: the first suspends
  of a boot wrote their heap buffer into guest memory the host had never
  backed. That buffer is gone. What is left is a tail of about 100 µs
  that has not been investigated. The diff suspend has none (17 against
  17 µs).
- **A request to a running agent with 128 MiB of state** takes 238 µs:
  the digest reads one word of each of its 32,768 pages. It is only 4.9
  times faster than Firecracker's 1.2 ms, of which the serial console is
  about 1 ms.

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
  and memory rows. Ratios of 10× and more are robust to that. The memory
  ratios at 1 and 10 copies (1.0 to 1.4×) are within what another run
  could move; those at 100 copies (2.4 and 6.0×) did not move across
  the three rounds of this run.
- **What a snapshot size means.** Rhizo's snapshot size is the bytes it
  holds: its heap bytes plus the frames it refers to. Its diff size is
  its heap bytes alone: the records and sections it adds, the pages it
  copied among them. Firecracker's sizes are the files it wrote.
- **Not yet measured:** gVisor checkpoint and restore, a CPython agent,
  AArch64, parallel restores, and a Rhizo snapshot exported to a file
  (tasks 7.1 to 7.4 of change `add-vm-comparison`).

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
