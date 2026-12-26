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
| Diff saved as a file | a tracked save, then resume (lazy), one request, suspend, and the save as a diff of the save before timed (`export_tracked`, as `cell.save_diff_us`); its size is that file's bytes, made in the kernel's memory, not sent to the host | the same diff snapshot: it is a file already, so the same figures |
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

Run [51914116805](https://github.com/davidsalvat/rhizo/actions/runs/51914116805)
on `main` at `738856a`, 2026-12-26, GitHub-hosted `ubuntu-24.04`, runner
class `intel-xeon-platinum-8573c` (4 CPUs, KVM). It is the first run
since change `smaller-diffs`, which splits a clean 2 MiB page on its
first write, so a diff file holds the 4 KiB pages written instead of the
2 MiB page around them. Each cell of the tables reads: median (90th
percentile, number of samples).
- Rhizo: 3 boots per state size, 7 samples of each operation per boot,
  forks once per boot.
- Firecracker: 7 boots and 7 restores per state size, 3 requests per
  boot, 3 diff snapshots, 3 rounds of forks.

The previous run,
[51296154062](https://github.com/davidsalvat/rhizo/actions/runs/51296154062)
(commit `d68e763`, runner class `amd-epyc-9v74-80-core-processor`), ran
on another class of machine. Only figures that do not depend on the
machine compare across the two runs (memory and snapshot sizes).

### 16 MiB of state

| Operation | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|
| Cold start until the answer | 1.8 ms (4.0 ms, 21) | 209.5 ms (217.4 ms, 7) | 117× |
| One request to a running agent | 24 µs (27 µs, 21) | 1.4 ms (1.6 ms, 21) | 60× |
| Suspend (full snapshot) | 29 µs (211 µs, 21) | 2,260 ms (2,807 ms, 7) | about 77,000× |
| Diff snapshot after one request | 26 µs (27 µs, 21) | 15.8 ms (25.2 ms, 3) | 604× |
| Diff saved as a file after one request | 17 µs (19 µs, 21) | 15.8 ms (25.2 ms, 3) | 935× |
| Snapshot size | 16.8 MiB | 512.0 MiB | 30× |
| Diff snapshot size | 7 KiB | 523 KiB (539 KiB, 3) | 80× |
| Diff file size | 38 KiB | 523 KiB (539 KiB, 3) | 14× |
| Resume until the answer | 55 µs (177 µs, 21) | 46.4 ms (48.6 ms, 7) | 838× |
| Fork 1 until it answered | 755 µs (763 µs, 3) | 46.6 ms (47.3 ms, 3) | 62× |
| Fork 10 until all answered | 1.5 ms (1.5 ms, 3) | 469 ms (471 ms, 3) | 303× |
| Fork 100 until all answered | 15.8 ms (16.4 ms, 3) | 4,986 ms (5,026 ms, 3) | 315× |
| Host memory per instance at 1 | 31.0 MiB | 29.7 MiB | 1.0× |
| Host memory per instance at 10 | 3.2 MiB | 4.1 MiB | 1.3× |
| Host memory per instance at 100 | 380 KiB | 2.1 MiB | 5.7× |
| Kernel memory per cell at 1, 10, 100 | 60, 62, 63 KiB | — | — |
| Rhizo VM boot, once per machine | 11.9 ms (13.5 ms, 3) | — | — |

### 128 MiB of state

| Operation | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|
| Cold start until the answer | 17.8 ms (29.4 ms, 21) | 489.6 ms (497.3 ms, 7) | 28× |
| One request to a running agent | 191 µs (211 µs, 21) | 1.1 ms (1.6 ms, 21) | 6.0× |
| Suspend (full snapshot) | 30 µs (239 µs, 21) | 2,284 ms (2,776 ms, 7) | about 76,000× |
| Diff snapshot after one request | 27 µs (30 µs, 21) | 22.7 ms (36.3 ms, 3) | 838× |
| Diff saved as a file after one request | 18 µs (91 µs, 21) | 22.7 ms (36.3 ms, 3) | 1,243× |
| Snapshot size | 128.8 MiB | 512.0 MiB | 4.0× |
| Diff snapshot size | 8 KiB | 1.2 MiB (1.3 MiB, 3) | 162× |
| Diff file size | 40 KiB | 1.2 MiB (1.3 MiB, 3) | 32× |
| Resume until the answer | 245 µs (373 µs, 21) | 288.3 ms (300.0 ms, 7) | 1,175× |
| Fork 1 until it answered | 892 µs (960 µs, 3) | 291 ms (302 ms, 3) | 326× |
| Fork 10 until all answered | 3.4 ms (3.7 ms, 3) | 2,961 ms (2,979 ms, 3) | 865× |
| Fork 100 until all answered | 32.7 ms (32.7 ms, 3) | 29,579 ms (29,639 ms, 3) | 905× |
| Host memory per instance at 1 | 143.1 MiB | 146.9 MiB | 1.0× |
| Host memory per instance at 10 | 14.4 MiB | 16.5 MiB | 1.1× |
| Host memory per instance at 100 | 1.5 MiB | 3.4 MiB | 2.3× |
| Kernel memory per cell at 1, 10, 100 | 60, 62, 63 KiB | — | — |
| Rhizo VM boot, once per machine | 12.9 ms (14.3 ms, 3) | — | — |

## Reading

### Where Rhizo wins

- **Time, everywhere a whole VM is involved.** Cold start is 28 to 117
  times faster. Booting Linux is most of Firecracker's 210 ms at 16 MiB.
  A copy until it answers is 62 to 905 times faster.
- **Suspend and resume** (change `incremental-suspend`). Rhizo's suspend
  takes 29 and 30 µs: it moves the cell's frames into the snapshot
  instead of copying them, so its time hardly depends on the state.
  Resume until the answer takes 55 and 245 µs, 838 to 1,175 times
  faster than Firecracker; frames come back without a copy on the first
  touch, and the answer reads every page.
- **The diff in memory.** Rhizo's second suspend, after one request,
  takes 26 and 27 µs; Firecracker's diff snapshot takes 15.8 and
  22.7 ms. Rhizo's diff size is 7 and 8 KiB: its records and sections,
  every page staying in a frame. Firecracker's diff is 523 KiB and
  1.2 MiB. See "What to keep in mind" for what the two hold.
- **The diff as a file** (changes `diff-save` and `smaller-diffs`).
  - **Size.** The file is 38 and 40 KiB (39,415 and 40,759 bytes), 14
    and 32 times smaller than Firecracker's diff. The request changes one
    byte of the agent's state, so the file holds the few 4 KiB pages it
    wrote, the records of every other page, and the file's sections. It does not grow with the
    pages the agent only reads. A request that writes much of its state
    would make a file about that large: these ratios hold for an agent
    that changes little between saves.
  - **Before `smaller-diffs`** the file was 2.7 MiB at both sizes, 5.2
    and 2.2 times Firecracker's. A write to a clean 2 MiB page dirtied
    all of it, and the program's read-only pages were written whole in
    every diff. A page written densely (at least 256 of its 512 pages)
    still goes whole into the next diff, as one 2 MiB page.
  - **Time.** Saving it takes 17 and 18 µs. The previous run, on
    another class of machine, took 395 and 406 µs to lay out 2.7 MiB.
    Firecracker's diff snapshot takes 935 and 1,243 times that. The two do not do the
    same work: Rhizo's figure is the file's bytes made in the Rhizo VM's
    memory, not yet sent to the host, while Firecracker's includes
    writing its files to the host's page cache.
- **Copies, in time and in memory.** A Rhizo copy writes one byte of
  its state per request, and pays one 4 KiB page for it (change
  `cow-small-pages`; `cell.large_write_bytes` in `bench/README.md` is
  36 KiB for such a copy).
  - Kernel memory per cell is 63 KiB at 100 copies, the same as in the
    previous run. That figure does not depend on the machine.
  - Host memory per instance at 100 copies is 5.7 times smaller than
    Firecracker's at 16 MiB of state (380 KiB against 2.1 MiB), and 2.3
    times smaller at 128 MiB (1.5 against 3.4 MiB). Both sides count the
    shared state once, so 1/100 of it is in each figure (0.16 and
    1.28 MiB).
  - What is left per copy: about 0.2 MiB for Rhizo (its 63 KiB of kernel
    memory, the pages it wrote, and 1/100 of the VM's own memory), and
    about 1.9 to 2.1 MiB for Firecracker (the guest's own writes after
    the restore, and Firecracker's process).

  These per-copy figures are estimated from the rows above, not
  measured apart.
- **A copy is cheaper than a cold start.** At 16 MiB a copy answers in
  755 µs against 1.8 ms for a cold start.
- **Cost that hardly grows with the state.** A Rhizo copy costs 0.76 ms
  at 16 MiB and 0.89 ms at 128 MiB. A Firecracker restore grows from 46 to
  291 ms, because the guest faults its state back from the memory file
  page by page when the agent reads it. Design D7 makes every answer read
  every page on purpose: a lazy restore that never touches its memory
  would look free until the agent works.

### Where Rhizo loses or ties

- **Memory with a single instance: a tie.** At one copy both sides hold
  the agent's whole state once (31.0 against 29.7 MiB at 16 MiB, 143.1
  against 146.9 MiB at 128 MiB). Rhizo's advantage grows with the number
  of copies; at 10 copies it is only 1.1 to 1.3 times.
- **A suspended Rhizo cell keeps its memory.** A suspended cell's frames
  stay in the Rhizo VM, held by its snapshot and counted against its
  quota. A paused Firecracker VM whose snapshot is on disk can exit and
  give its memory back to the host. Rhizo gives a suspended cell's
  memory back only when the snapshot is saved to a file and dropped. A
  whole save copies every page, and this comparison does not time it;
  a diff save copies the pages written since the last tracked save, and
  the rows above time it.
- **The diff file stays in the kernel's memory here.** The row times
  the file's bytes made in the Rhizo VM. `rhizo save` then sends them to
  the host over TCP, which this comparison does not time. Firecracker's
  figure includes writing its files to the host's page cache.
- **Spread of Rhizo's suspend.** The 90th percentile is 7 to 8 times the
  median (211 against 29 µs at 16 MiB, 239 against 30 µs at 128 MiB).
  The tail of about 200 µs has not been investigated. The diff suspend
  has almost none (27 against 26 µs, 30 against 27 µs).
- **A request to a running agent with 128 MiB of state** takes 191 µs:
  the digest reads one word of each of its 32,768 pages. It is only 6.0
  times faster than Firecracker's 1.1 ms, of which the serial console is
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
- **One run on a shared runner**, with small sample counts for the fork,
  memory and Firecracker diff rows. Ratios of 10× and more are robust to
  that, except for Firecracker's diff snapshot at 128 MiB: its 3
  samples do not agree between runs. It was 4.4 ms (p90 41.5 ms) two
  runs ago, 43.6 ms (p90 131.6 ms) in the previous run and 22.7 ms (p90
  36.3 ms) in this one, each on another class of machine. So the 838×
  of the in-memory diff and the 1,243× of the diff file rest on that
  spread; against 4.4 ms they would be about 160× and 240×. The results
  keep only the median and the 90th percentile, not each sample. The
  memory ratios at 1 and 10 copies (1.0 to 1.3×) are within what
  another run could move; those at 100 copies (2.3 and 5.7×) moved by
  less than 0.1 across the last two runs.
- **What a snapshot size means.** Rhizo's snapshot size is the bytes it
  holds: its heap bytes plus the frames it refers to. Its diff size is
  its heap bytes alone: the records and sections it adds, the pages it
  copied among them. Its diff file size is the bytes of the file
  `rhizo save --since` would write. Firecracker's sizes are the files it
  wrote.
- **Not yet measured:** gVisor checkpoint and restore, a CPython agent,
  AArch64, parallel restores, and a whole Rhizo snapshot saved to a file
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
