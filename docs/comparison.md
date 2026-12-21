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

Run [50716273851](https://github.com/davidsalvat/rhizo/actions/runs/50716273851)
on commit `5ea52c1`, 2026-12-21, GitHub-hosted `ubuntu-24.04`, runner
class `amd-epyc-9v74-80-core-processor` (4 CPUs, KVM). It is the first
run after change `cow-small-pages`, which copies only the 4 KiB written
when a copy writes to a shared 2 MiB page. Each cell of the tables
reads: median (90th percentile, number of samples).
- Rhizo: 3 boots per state size, 7 samples of each operation per boot,
  forks once per boot.
- Firecracker: 7 boots and 7 restores per state size, 3 requests per
  boot, 3 diff snapshots, 3 rounds of forks.

The previous run,
[50690415776](https://github.com/davidsalvat/rhizo/actions/runs/50690415776)
(commit `d834e42`, runner class `intel-xeon-platinum-8573c`), came before
that change. It ran on another class of machine, so only figures that do
not depend on the machine compare across the two runs: memory and
snapshot sizes.

### 16 MiB of state

| Operation | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|
| Cold start until the answer | 1.2 ms (1.4 ms, 21) | 247.5 ms (255.6 ms, 7) | 212× |
| One request to a running agent | 26 µs (28 µs, 21) | 1.1 ms (1.2 ms, 21) | 43× |
| Suspend (full snapshot) | 2.0 ms (36.4 ms, 21) | 2,678 ms (3,371 ms, 7) | 1,336× |
| Diff snapshot after one request | — | 25.0 ms (37.2 ms, 3) | — |
| Snapshot size | 16.2 MiB | 512.0 MiB | 32× |
| Diff snapshot size | — | 526 KiB (1.0 MiB, 3) | — |
| Resume until the answer | 1.5 ms (1.7 ms, 21) | 52.4 ms (54.3 ms, 7) | 36× |
| Fork 1 until it answered | 449 µs (468 µs, 3) | 56.0 ms (56.7 ms, 3) | 125× |
| Fork 10 until all answered | 1.8 ms (1.8 ms, 3) | 556 ms (618 ms, 3) | 317× |
| Fork 100 until all answered | 16.0 ms (16.0 ms, 3) | 5,736 ms (6,069 ms, 3) | 359× |
| Host memory per instance at 1 | 28.8 MiB | 29.7 MiB | 1.0× |
| Host memory per instance at 10 | 2.9 MiB | 4.7 MiB | 1.6× |
| Host memory per instance at 100 | 357 KiB | 2.1 MiB | 6.1× |
| Kernel memory per cell at 1, 10, 100 | 72, 63, 63 KiB | — | — |
| Rhizo VM boot, once per machine | 11.4 ms (11.5 ms, 3) | — | — |

### 128 MiB of state

| Operation | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|
| Cold start until the answer | 11.0 ms (11.4 ms, 21) | 632.7 ms (720.4 ms, 7) | 57× |
| One request to a running agent | 271 µs (322 µs, 21) | 1.3 ms (1.6 ms, 21) | 4.6× |
| Suspend (full snapshot) | 14.9 ms (303.5 ms, 21) | 2,468 ms (3,097 ms, 7) | 166× |
| Diff snapshot after one request | — | 85.6 ms (249.6 ms, 3) | — |
| Snapshot size | 128.2 MiB | 512.0 MiB | 4.0× |
| Diff snapshot size | — | 1.2 MiB (1.3 MiB, 3) | — |
| Resume until the answer | 12.4 ms (13.0 ms, 21) | 348.5 ms (375.5 ms, 7) | 28× |
| Fork 1 until it answered | 1.1 ms (1.3 ms, 3) | 346 ms (361 ms, 3) | 310× |
| Fork 10 until all answered | 4.0 ms (4.3 ms, 3) | 3,546 ms (3,647 ms, 3) | 881× |
| Fork 100 until all answered | 34.7 ms (37.2 ms, 3) | 35,090 ms (36,094 ms, 3) | 1,011× |
| Host memory per instance at 1 | 140.9 MiB | 147.1 MiB | 1.0× |
| Host memory per instance at 10 | 14.2 MiB | 16.5 MiB | 1.2× |
| Host memory per instance at 100 | 1.5 MiB | 3.5 MiB | 2.4× |
| Kernel memory per cell at 1, 10, 100 | 132, 69, 63 KiB | — | — |
| Rhizo VM boot, once per machine | 12.2 ms (12.6 ms, 3) | — | — |

## Reading

### Where Rhizo wins

- **Time, everywhere a whole VM is involved.** Cold start is 57 to 212
  times faster. Booting Linux is most of Firecracker's 248 ms at 16 MiB.
  Resuming until the agent answers is 28 to 36 times faster. A copy
  until it answers is 125 to 1,011 times faster.
- **Copies, in time and in memory.** A Rhizo copy writes one byte of
  its state per request. It now pays one 4 KiB page for it, where it
  used to pay a 2 MiB page (change `cow-small-pages`;
  `cell.large_write_bytes` in `bench/README.md` is 36 KiB for such a
  copy).
  - Kernel memory per cell fell from 2.1 MiB in the previous run to
    63 KiB at 100 copies. That figure does not depend on the machine.
  - Host memory per instance at 100 copies is 6.1 times smaller than
    Firecracker's at 16 MiB of state (357 KiB against 2.1 MiB), and 2.4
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
  449 µs against 1.2 ms for a cold start. In the previous run it was
  4.9 ms, slower than a cold start (1.9 ms) on that machine. The 2 MiB
  copy-on-write, onto guest memory the host had not backed yet, was most
  of it.
- **Cost that hardly grows with the state.** A Rhizo copy costs 0.45 ms
  at 16 MiB and 1.1 ms at 128 MiB. A Firecracker restore grows from 56 to
  346 ms, because the guest faults its state back from the memory file
  page by page when the agent reads it. Design D7 makes every answer read
  every page on purpose: a lazy restore that never touches its memory
  would look free until the agent works.
- **Full suspend.** 2.0 and 14.9 ms against about 2.5 s. Firecracker's
  full snapshot writes the whole 512 MiB of guest memory whatever the
  agent holds. Rhizo's snapshot is the cell's own memory (16.2 and
  128.2 MiB).

### Where Rhizo loses or ties

- **Memory with a single instance: a tie.** At one copy both sides hold
  the agent's whole state once (28.8 against 29.7 MiB at 16 MiB, 140.9
  against 147.1 MiB at 128 MiB). Rhizo's advantage grows with the number
  of copies; at 10 copies it is only 1.2 to 1.6 times.
- **Incremental snapshots.** Firecracker's diff snapshot, with dirty-page
  tracking on, holds 0.5 to 1.2 MiB. Rhizo has no incremental suspend: it
  writes the whole cell every time, 128 MiB at 128 MiB of state, a
  hundred times larger than Firecracker's diff. In time, Rhizo's full
  suspend (2.0 and 14.9 ms) was faster than Firecracker's diff (25 and
  86 ms) in this run; in the previous run the diff was faster (7 to
  9 ms). A diff must be merged into its base before a restore, which
  this comparison does not time.
- **Spread of Rhizo's suspend.** The 90th percentile is 18 times the
  median at 16 MiB (36.4 against 2.0 ms) and 20 times at 128 MiB. The
  likely cause, not verified: the first samples of a boot grow the kernel
  heap into memory the host has not backed yet.
- **A request to a running agent with 128 MiB of state** takes 271 µs:
  the digest reads one word of each of its 32,768 pages. It is only 4.6
  times faster than Firecracker's 1.3 ms, of which the serial console is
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
  ratios at 1 and 10 copies (1.0 to 1.6×) are within what another run
  could move; those at 100 copies (2.4 and 6.1×) did not move across
  the three rounds of this run.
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
