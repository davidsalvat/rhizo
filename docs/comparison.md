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

Run [51296154062](https://github.com/davidsalvat/rhizo/actions/runs/51296154062)
on commit `d68e763` (branch `w12-diff-compare`: `main` at `43cdbe0` and
the two new rows), 2026-12-23, GitHub-hosted `ubuntu-24.04`, runner
class `amd-epyc-9v74-80-core-processor` (4 CPUs, KVM). It is the first
run with a diff saved as a file (change `diff-save`). Each cell of the
tables reads: median (90th percentile, number of samples).
- Rhizo: 3 boots per state size, 7 samples of each operation per boot,
  forks once per boot.
- Firecracker: 7 boots and 7 restores per state size, 3 requests per
  boot, 3 diff snapshots, 3 rounds of forks.

The previous run,
[50753062780](https://github.com/davidsalvat/rhizo/actions/runs/50753062780)
(commit `da24ba3`, runner class `amd-epyc-9v45-96-core-processor`), ran
on another class of machine. Only figures that do not depend on the
machine compare across the two runs (memory and snapshot sizes).

### 16 MiB of state

| Operation | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|
| Cold start until the answer | 1.1 ms (1.4 ms, 21) | 222.6 ms (225.8 ms, 7) | 205× |
| One request to a running agent | 24 µs (24 µs, 21) | 850 µs (1.1 ms, 21) | 36× |
| Suspend (full snapshot) | 23 µs (172 µs, 21) | 2,478 ms (3,165 ms, 7) | about 110,000× |
| Diff snapshot after one request | 21 µs (25 µs, 21) | 10.6 ms (22.8 ms, 3) | 515× |
| Diff saved as a file after one request | 395 µs (476 µs, 21) | 10.6 ms (22.8 ms, 3) | 27× |
| Snapshot size | 16.8 MiB | 512.0 MiB | 30× |
| Diff snapshot size | 7 KiB | 530 KiB (534 KiB, 3) | 82× |
| Diff file size | 2.7 MiB | 530 KiB (534 KiB, 3) | 0.2× |
| Resume until the answer | 42 µs (141 µs, 21) | 49.4 ms (51.5 ms, 7) | 1,166× |
| Fork 1 until it answered | 419 µs (442 µs, 3) | 49.5 ms (50.3 ms, 3) | 118× |
| Fork 10 until all answered | 1.7 ms (1.7 ms, 3) | 492 ms (501 ms, 3) | 295× |
| Fork 100 until all answered | 15.4 ms (15.6 ms, 3) | 5,176 ms (5,571 ms, 3) | 337× |
| Host memory per instance at 1 | 30.3 MiB | 29.6 MiB | 1.0× |
| Host memory per instance at 10 | 3.1 MiB | 4.6 MiB | 1.5× |
| Host memory per instance at 100 | 372 KiB | 2.1 MiB | 5.8× |
| Kernel memory per cell at 1, 10, 100 | 72, 64, 63 KiB | — | — |
| Rhizo VM boot, once per machine | 10.7 ms (11.1 ms, 3) | — | — |

### 128 MiB of state

| Operation | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|
| Cold start until the answer | 9.8 ms (9.9 ms, 21) | 561.6 ms (637.0 ms, 7) | 57× |
| One request to a running agent | 249 µs (314 µs, 21) | 1.1 ms (1.2 ms, 21) | 4.5× |
| Suspend (full snapshot) | 26 µs (182 µs, 21) | 2,355 ms (3,020 ms, 7) | about 91,000× |
| Diff snapshot after one request | 25 µs (28 µs, 21) | 43.6 ms (131.6 ms, 3) | 1,767× |
| Diff saved as a file after one request | 406 µs (516 µs, 21) | 43.6 ms (131.6 ms, 3) | 107× |
| Snapshot size | 128.8 MiB | 512.0 MiB | 4.0× |
| Diff snapshot size | 8 KiB | 1.2 MiB (1.2 MiB, 3) | 159× |
| Diff file size | 2.7 MiB | 1.2 MiB (1.2 MiB, 3) | 0.5× |
| Resume until the answer | 288 µs (399 µs, 21) | 312.8 ms (329.6 ms, 7) | 1,086× |
| Fork 1 until it answered | 978 µs (980 µs, 3) | 310 ms (325 ms, 3) | 317× |
| Fork 10 until all answered | 3.7 ms (4.0 ms, 3) | 3,173 ms (3,295 ms, 3) | 860× |
| Fork 100 until all answered | 35.2 ms (37.8 ms, 3) | 31,679 ms (32,029 ms, 3) | 900× |
| Host memory per instance at 1 | 142.4 MiB | 146.6 MiB | 1.0× |
| Host memory per instance at 10 | 14.3 MiB | 16.5 MiB | 1.2× |
| Host memory per instance at 100 | 1.5 MiB | 3.5 MiB | 2.3× |
| Kernel memory per cell at 1, 10, 100 | 144, 71, 63 KiB | — | — |
| Rhizo VM boot, once per machine | 12.1 ms (13.1 ms, 3) | — | — |

## Reading

### Where Rhizo wins

- **Time, everywhere a whole VM is involved.** Cold start is 57 to 205
  times faster. Booting Linux is most of Firecracker's 223 ms at 16 MiB.
  A copy until it answers is 118 to 900 times faster.
- **Suspend and resume** (change `incremental-suspend`). Rhizo's suspend
  takes 23 and 26 µs: it moves the cell's frames into the snapshot
  instead of copying them, so its time hardly depends on the state.
  Resume until the answer takes 42 and 288 µs, 1,086 to 1,166 times
  faster than Firecracker; frames come back without a copy on the first
  touch, and the answer reads every page.
- **The diff in memory.** Rhizo's second suspend, after one request,
  takes 21 and 25 µs; Firecracker's diff snapshot takes 10.6 and
  43.6 ms. Rhizo's diff size is 7 and 8 KiB: its records and sections,
  every page staying in a frame. Firecracker's diff is 530 KiB and
  1.2 MiB. See "What to keep in mind" for what the two hold.
- **The diff as a file, in time** (change `diff-save`). Saving it as a
  diff of the last tracked save takes 395 and 406 µs, and its time
  hardly depends on the state. Firecracker's diff snapshot takes 27 and
  107 times that. The two do not do the same work: Rhizo's figure is
  the file's bytes made in the Rhizo VM's memory, not yet sent to the
  host, while Firecracker's includes writing its files to the host's
  page cache. Firecracker's 128 MiB figure is also uncertain (see "One
  run on a shared runner").
- **Copies, in time and in memory.** A Rhizo copy writes one byte of
  its state per request, and pays one 4 KiB page for it (change
  `cow-small-pages`; `cell.large_write_bytes` in `bench/README.md` is
  36 KiB for such a copy).
  - Kernel memory per cell is 63 KiB at 100 copies, the same as in the
    previous run. That figure does not depend on the machine.
  - Host memory per instance at 100 copies is 5.8 times smaller than
    Firecracker's at 16 MiB of state (372 KiB against 2.1 MiB), and 2.3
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
  419 µs against 1.1 ms for a cold start.
- **Cost that hardly grows with the state.** A Rhizo copy costs 0.42 ms
  at 16 MiB and 0.98 ms at 128 MiB. A Firecracker restore grows from 49 to
  310 ms, because the guest faults its state back from the memory file
  page by page when the agent reads it. Design D7 makes every answer read
  every page on purpose: a lazy restore that never touches its memory
  would look free until the agent works.

### Where Rhizo loses or ties

- **The diff file is larger than Firecracker's.** Rhizo's diff file is
  2.7 MiB at 16 and at 128 MiB of state (2,816,519 and 2,817,863 bytes;
  `cell.save_diff_bytes`, at 8 MiB, is 2,816,423): 5.2 and 2.2 times
  Firecracker's diff. It does not grow with the state, so the pages the
  request wrote are a small part of it. What the rest is has not been
  measured apart. By the code, a page is marked clean at a tracked save
  only if it is writable and not writable-or-executable
  (`rhizo_snapshot::Snapshot::export_tracked`), so the agent's read-only
  and executable pages are written whole in every diff.
- **Memory with a single instance: a tie.** At one copy both sides hold
  the agent's whole state once (30.3 against 29.6 MiB at 16 MiB, 142.4
  against 146.6 MiB at 128 MiB). Rhizo's advantage grows with the number
  of copies; at 10 copies it is only 1.2 to 1.5 times.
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
  median (172 against 23 µs at 16 MiB, 182 against 26 µs at 128 MiB).
  The tail of about 150 µs has not been investigated. The diff suspend
  has almost none (25 against 21 µs, 28 against 25 µs).
- **A request to a running agent with 128 MiB of state** takes 249 µs:
  the digest reads one word of each of its 32,768 pages. It is only 4.5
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
  samples do not agree between runs. It was 4.4 ms (p90 41.5 ms) in the
  previous run and 43.6 ms (p90 131.6 ms) in this one, on another class
  of machine. So the 1,767× of the in-memory diff and the 107× of the
  diff file rest on that spread. Against the previous run's 4.4 ms they
  would be about 180× and 11×. The results keep only the median and
  the 90th percentile, not each sample. The memory
  ratios at 1 and 10 copies (1.0 to 1.5×) are within what another run
  could move; those at 100 copies (2.3 and 5.8×) did not move across
  the three rounds of this run.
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
