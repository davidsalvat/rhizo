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
| Suspend to a file on the host | a control kernel, driven as `rhizo` drives it: `suspend`, a tracked `save` sent to the host over TCP, written to a file (page cache, no `fsync`) | `PATCH /vm Paused` and `PUT /snapshot/create` (full): its files on the host |
| Diff to a file on the host | resume, one request, `suspend`, a `save` since the tracked one, written to a file | the diff snapshot below: a file already |
| From a file on the host until the answer | the agent killed; the whole file read, `load` over TCP, `resume`, one request | a new Firecracker process, `PUT /snapshot/load`, one request |
| Cold start until the answer | spawn a cell, wait for `agent-ready`, one request, its answer | launch Firecracker with a config file, boot Linux, same three steps |
| One request | a request to a running agent | the same, over the serial console |
| Suspend, in the VM's memory | `Host::suspend`, no file | `PATCH /vm Paused` and `PUT /snapshot/create` (full) |
| Diff snapshot | suspend, resume (lazy), one request, then the second `Host::suspend` timed; its size is that snapshot's heap bytes | on boots with dirty-page tracking: full snapshot, resume, one request, pause, diff snapshot |
| Diff file, in the VM's memory | a tracked save, then resume (lazy), one request, suspend, and the save as a diff of the save before timed (`export_tracked`, as `cell.save_diff_us`); its size is that file's bytes, made in the kernel's memory, not sent to the host | the same diff snapshot: it is a file already, so the same figures |
| Resume until the answer, from the VM's memory | `Host::resume` (lazy), one request | a new Firecracker process, `PUT /snapshot/load` (`File` backend, `resume_vm`), one request |
| Fork N (1, 10, 100) until all answered | N copies of a frozen template, one after the other | N restores of one snapshot, one after the other, all kept running |
| Host memory per instance at N | the Rhizo VM's PSS divided by N | the summed PSS of the N Firecracker processes divided by N |

The first three rows do the same work on both sides: a snapshot written
to a file on the host and an agent brought back from it (design D17).
Rhizo's file rows are timed on the host, like Firecracker's, and include
the control channel and TCP through the VM's network card. The other
Rhizo rows stay in the Rhizo VM's memory, with no file, and are timed
inside its VM with the kernel's counter. Firecracker is
timed on the host, from just before its process starts (or the API request
leaves) to the answer read from its output. A request reaches the agent on
its standard input: the cell's host input pipe in Rhizo, and the emulated
UART in Firecracker, one VM exit per byte. The "one request" row shows
what that path costs.

## Results

Run [51923940109](https://github.com/davidsalvat/rhizo/actions/runs/51923940109)
on commit `5067891` (branch `compare-file-snapshots`: `main` at `b568333`
and the file rows), 2026-12-26, GitHub-hosted `ubuntu-24.04`, runner
class `amd-epyc-9v45-96-core-processor` (4 CPUs, KVM). It is the first
run with a whole Rhizo snapshot saved to a file and loaded back. Each
cell of the tables reads: median (90th percentile, number of samples).
- Rhizo: 3 boots per state size, 7 samples of each operation per boot,
  forks once per boot; for the file rows, 3 boots of a control kernel
  with 7 agents each.
- Firecracker: 7 boots and 7 restores per state size, 3 requests per
  boot, 3 diff snapshots, 3 rounds of forks.

The previous run,
[51914116805](https://github.com/davidsalvat/rhizo/actions/runs/51914116805)
(`main` at `738856a`, runner class `intel-xeon-platinum-8573c`), ran on
another class of machine. Only figures that do not depend on the machine
compare across the two runs (memory and snapshot sizes).

### 16 MiB of state

| Operation | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|
| **Suspend to a file on the host** | 141 ms (172 ms, 21) | 2,493 ms (3,247 ms, 7) | 18× |
| **Diff to a file on the host after one request** | 1.1 ms (1.2 ms, 21) | 24.4 ms (35.6 ms, 3) | 22× |
| **From a file on the host until the answer** | 108 ms (115 ms, 21) | 52.1 ms (55.2 ms, 7) | 0.48× (Rhizo slower) |
| Snapshot file size | 16.8 MiB | 512.0 MiB | 30× |
| Diff file size | 38 KiB | 1.0 MiB (1.0 MiB, 3) | 27× |
| Cold start until the answer | 1.2 ms (1.7 ms, 21) | 209.5 ms (216.7 ms, 7) | 179× |
| One request to a running agent | 30 µs (33 µs, 21) | 892 µs (1.1 ms, 21) | 29× |
| Fork 1 until it answered | 492 µs (493 µs, 3) | 53.5 ms (54.3 ms, 3) | 109× |
| Fork 10 until all answered | 1.8 ms (1.8 ms, 3) | 524 ms (545 ms, 3) | 296× |
| Fork 100 until all answered | 16.8 ms (17.3 ms, 3) | 5,569 ms (5,648 ms, 3) | 331× |
| Host memory per instance at 1 | 31.0 MiB | 29.6 MiB | 1.0× |
| Host memory per instance at 10 | 3.2 MiB | 4.6 MiB | 1.5× |
| Host memory per instance at 100 | 380 KiB | 2.1 MiB | 5.7× |
| Kernel memory per cell at 1, 10, 100 | 60, 62, 63 KiB | — | — |
| Rhizo VM boot, once per machine | 11.4 ms (11.7 ms, 3) | — | — |

Kept in the Rhizo VM's memory, no file on the host (not the same work
as Firecracker's, which writes files):

| Operation | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|
| Suspend, in memory | 18 µs (259 µs, 21) | 2,493 ms (3,247 ms, 7) | not the same work |
| Diff snapshot after one request, in memory | 16 µs (21 µs, 21) | 24.4 ms (35.6 ms, 3) | not the same work |
| Diff file made in the VM's memory | 13 µs (15 µs, 21) | 24.4 ms (35.6 ms, 3) | not the same work |
| Snapshot size in memory | 16.8 MiB | 512.0 MiB | 30× |
| Diff snapshot size in memory | 7 KiB | 1.0 MiB (1.0 MiB, 3) | 161× |
| Resume from memory until the answer | 41 µs (177 µs, 21) | 52.1 ms (55.2 ms, 7) | not the same work |

### 128 MiB of state

| Operation | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|
| **Suspend to a file on the host** | 1,006 ms (1,286 ms, 21) | 2,502 ms (3,451 ms, 7) | 2.5× |
| **Diff to a file on the host after one request** | 1.2 ms (1.3 ms, 21) | 4.7 ms (4.8 ms, 3) | 3.8× |
| **From a file on the host until the answer** | 855 ms (862 ms, 21) | 332 ms (338 ms, 7) | 0.39× (Rhizo slower) |
| Snapshot file size | 128.8 MiB | 512.0 MiB | 4.0× |
| Diff file size | 40 KiB | 1.3 MiB (1.3 MiB, 3) | 33× |
| Cold start until the answer | 11.1 ms (11.5 ms, 21) | 541.8 ms (558.2 ms, 7) | 49× |
| One request to a running agent | 268 µs (343 µs, 21) | 1.2 ms (3.2 ms, 21) | 4.6× |
| Fork 1 until it answered | 1.0 ms (1.0 ms, 3) | 337 ms (353 ms, 3) | 327× |
| Fork 10 until all answered | 4.4 ms (8.1 ms, 3) | 3,307 ms (3,341 ms, 3) | 745× |
| Fork 100 until all answered | 44.0 ms (44.1 ms, 3) | 33,650 ms (33,847 ms, 3) | 765× |
| Host memory per instance at 1 | 143.1 MiB | 146.8 MiB | 1.0× |
| Host memory per instance at 10 | 14.4 MiB | 16.4 MiB | 1.1× |
| Host memory per instance at 100 | 1.5 MiB | 3.5 MiB | 2.3× |
| Kernel memory per cell at 1, 10, 100 | 60, 62, 63 KiB | — | — |
| Rhizo VM boot, once per machine | 10.9 ms (11.0 ms, 3) | — | — |

Kept in the Rhizo VM's memory, no file on the host:

| Operation | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|
| Suspend, in memory | 29 µs (268 µs, 21) | 2,502 ms (3,451 ms, 7) | not the same work |
| Diff snapshot after one request, in memory | 24 µs (39 µs, 21) | 4.7 ms (4.8 ms, 3) | not the same work |
| Diff file made in the VM's memory | 14 µs (98 µs, 21) | 4.7 ms (4.8 ms, 3) | not the same work |
| Snapshot size in memory | 128.8 MiB | 512.0 MiB | 4.0× |
| Diff snapshot size in memory | 8 KiB | 1.3 MiB (1.3 MiB, 3) | 167× |
| Resume from memory until the answer | 334 µs (537 µs, 21) | 332 ms (338 ms, 7) | not the same work |

### The same agent in CPython

The agent above does almost nothing between requests. This one
([`cells/python/agent_state.py`](../cells/python/agent_state.py), design
D18) has the same protocol and the same digests, in the same static
CPython 3.13 on both sides, so each instance also carries an interpreter.

Run [51975320814](https://github.com/davidsalvat/rhizo/actions/runs/51975320814)
on commit `ae63a14`, 2026-12-26, runner class
`amd-epyc-7763-64-core-processor` (4 CPUs, KVM): another run and another
class of machine than the tables above, so do not compare times across
them. The rows through files are missing: the control kernel, which makes
them, does not carry CPython.

| Operation | State | Rhizo | Firecracker | Firecracker / Rhizo |
|---|---|---|---|---|
| Cold start until the answer | 16 MiB | 11.6 ms (12.4 ms, 21) | 399 ms (474 ms, 7) | 34× |
| | 128 MiB | 38.4 ms (39.3 ms, 21) | 900 ms (943 ms, 7) | 23× |
| One request to a running agent | 16 MiB | 871 µs (911 µs, 21) | 2.0 ms (2.3 ms, 21) | 2.3× |
| | 128 MiB | 6.9 ms (7.0 ms, 21) | 7.6 ms (7.9 ms, 21) | 1.1× |
| Fork 1 until it answered | 16 MiB | 1.9 ms (2.0 ms, 3) | 70.0 ms (71.6 ms, 3) | 36× |
| | 128 MiB | 8.0 ms (8.1 ms, 3) | 379 ms (384 ms, 3) | 47× |
| Fork 100 until all answered | 16 MiB | 147 ms (147 ms, 3) | 7,254 ms (7,331 ms, 3) | 49× |
| | 128 MiB | 728 ms (761 ms, 3) | 38,669 ms (38,779 ms, 3) | 53× |
| Host memory per instance at 1 | 16 MiB | 61.2 MiB | 34.1 MiB | 0.56× (Rhizo larger) |
| | 128 MiB | 173.3 MiB | 146.6 MiB | 0.85× (Rhizo larger) |
| Host memory per instance at 10 | 16 MiB | 6.3 MiB | 5.6 MiB | 0.89× (Rhizo larger) |
| | 128 MiB | 17.6 MiB | 16.2 MiB | 0.92× (Rhizo larger) |
| Host memory per instance at 100 | 16 MiB | 872 KiB | 2.4 MiB | 2.9× |
| | 128 MiB | 2.0 MiB | 3.2 MiB | 1.6× |
| Kernel memory per cell at 100 | both | 247 KiB | — | — |

- **The advantage is smaller than with the C agent.** On the same machine
  the C agent starts 201 and 45 times faster in Rhizo, and one copy of it
  answers 124 times faster at 16 MiB. What the interpreter does costs the
  same on both sides, and it is now a large part of the time.
- **A request at 128 MiB is a tie.** Nearly all of it is Python reading
  one word of each page.
- **Up to 10 instances, Rhizo takes more host memory.** A copy costs four
  times the kernel memory of a copy of the C agent (247 against 63 KiB).
- **Diffs are larger too.** After one request the diff file made in the
  VM's memory holds 1.6 MiB, against Firecracker's 1.2 MiB and 918 KiB
  diff snapshots (16 and 128 MiB of state), and against 38 and 40 KiB for
  the C agent.
- Kept in the VM's memory, which is not Firecracker's work: suspend 271
  and 278 µs, resume until the answer 1.0 and 7.0 ms.

### Where a whole save and load spend their time

As the host sees them, in the same run (medians; not in the tables,
which these do not change). The bytes go by TCP through the VM's
virtio-net card; the control requests go over vsock.

| Part | 16 MiB | 128 MiB |
|---|---|---|
| **Save:** `suspend` | 0.13 ms | 0.14 ms |
| until the guest connects (the kernel encodes the file and its CRC32C, records the save in its audit ring, opens the connection) | 3.0 ms | 19.5 ms |
| until the first byte | 0.02 ms | 0.02 ms |
| the bytes over TCP | 132 ms | 955 ms |
| until `save`'s reply | 0.17 ms | 0.19 ms |
| writing the file (page cache) | 4.3 ms | 30.5 ms |
| **Load:** reading the file | 1.1 ms | 51.3 ms |
| until the guest connects | 0.37 ms | 0.57 ms |
| the host writing the bytes into its socket | 97.6 ms | 775 ms |
| until `load`'s reply (the rest of the bytes, decoding, CRC check) | 7.1 ms | 18.3 ms |
| `resume` | 0.25 ms | 0.26 ms |
| the first request until its answer | 1.0 ms | 8.9 ms |

The bytes over TCP are 90 to 95% of both: about 135 MiB/s for a save and
160 MiB/s for a load at 128 MiB in this run (about 80 MiB/s for a save in
an earlier run on another class of machine). Encoding, the CRC and the
disk are a few per cent.

## Reading

### Snapshots through files: the same work on both sides

- **Saving to a file: Rhizo wins, by less than in memory.** A whole save
  to the host takes 141 ms and 1.0 s, 18 and 2.5 times faster than
  Firecracker's full snapshot, because Rhizo's file holds the agent's
  pages (16.8 and 128.8 MiB) and Firecracker's holds the VM's 512 MiB. A
  VM sized to its agent would close most of that gap at 128 MiB.
- **The diff file: Rhizo wins.** 1.1 and 1.2 ms to a file on the host,
  22 and 3.8 times faster than Firecracker's diff snapshot, and 27 and
  33 times smaller (38 and 40 KiB against 1.0 and 1.3 MiB). The request
  changes one byte, so the file holds the few 4 KiB pages it wrote and
  the records of every other page (changes `diff-save` and
  `smaller-diffs`); an agent that writes much of its state between saves
  would make a file about that large.
- **Loading from a file: Rhizo loses, the largest loss in the table.** A
  load until the answer takes 108 and 855 ms, 2.1 and 2.6 times slower
  than a Firecracker restore (52 and 332 ms). Firecracker maps its
  memory file and faults pages in as the agent reads them; Rhizo copies
  every byte over TCP into the VM first. A whole save and load move
  their bytes at about 80 to 160 MiB/s, and that is where almost all the
  time goes (table above).
- **The first request after a load pays page copies.** It takes 1.0 and
  8.9 ms, against 30 and 268 µs for a request to an agent that never
  left.

### Where Rhizo wins

- **Time, everywhere a whole VM starts.** Cold start is 49 to 179 times
  faster. Booting Linux is most of Firecracker's 210 ms at 16 MiB. A copy
  until it answers is 109 to 765 times faster.
- **Copies, in time and in memory.** A Rhizo copy writes one byte of
  its state per request, and pays one 4 KiB page for it (change
  `cow-small-pages`; `cell.large_write_bytes` in `bench/README.md` is
  36 KiB for such a copy).
  - Kernel memory per cell is 63 KiB at 100 copies, the same as in the
    previous run. That figure does not depend on the machine.
  - Host memory per instance at 100 copies is 5.7 times smaller than
    Firecracker's at 16 MiB of state (380 KiB against 2.1 MiB), and 2.3
    times smaller at 128 MiB (1.5 against 3.5 MiB). Both sides count the
    shared state once, so 1/100 of it is in each figure (0.16 and
    1.28 MiB).
  - What is left per copy: about 0.2 MiB for Rhizo (its 63 KiB of kernel
    memory, the pages it wrote, and 1/100 of the VM's own memory), and
    about 2.0 to 2.2 MiB for Firecracker (the guest's own writes after
    the restore, and Firecracker's process).

  These per-copy figures are estimated from the rows above, not
  measured apart.
- **A copy is cheaper than a cold start.** At 16 MiB a copy answers in
  492 µs against 1.2 ms for a cold start.
- **Cost that hardly grows with the state.** A Rhizo copy costs 0.49 ms
  at 16 MiB and 1.0 ms at 128 MiB. A Firecracker restore grows from 54 to
  337 ms, because the guest faults its state back from the memory file
  page by page when the agent reads it. Design D7 makes every answer read
  every page on purpose: a lazy restore that never touches its memory
  would look free until the agent works.
- **Kept in the VM's memory, with no file** (changes `incremental-suspend`
  and `diff-save`). Suspend takes 18 and 29 µs, a diff 16 and 24 µs, a
  diff file made in memory 13 and 14 µs, and a resume until the answer
  41 and 334 µs. These do not do Firecracker's work (no file reaches the
  host), so their ratios are not a comparison; they show what a cell
  costs while its snapshot stays in the Rhizo VM.

### Where Rhizo loses or ties

- **Loading from a file**, above: 2.1 and 2.6 times slower.
- **Memory with a single instance: a tie.** At one copy both sides hold
  the agent's whole state once (31.0 against 29.6 MiB at 16 MiB, 143.1
  against 146.8 MiB at 128 MiB). Rhizo's advantage grows with the number
  of copies; at 10 copies it is only 1.1 to 1.5 times.
- **A suspended Rhizo cell keeps its memory** until it is saved to a
  file and dropped. A paused Firecracker VM whose snapshot is on disk can
  exit and give its memory back to the host. The file rows above time
  that save.
- **Spread of Rhizo's in-memory suspend.** The 90th percentile is 9 to 14
  times the median (259 against 18 µs at 16 MiB, 268 against 29 µs at
  128 MiB). The tail of about 250 µs has not been investigated.
- **A request to a running agent with 128 MiB of state** takes 268 µs:
  the digest reads one word of each of its 32,768 pages. It is only 4.6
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
- **One run on a shared runner**, with small sample counts for the fork,
  memory and Firecracker diff rows. Firecracker's diff snapshot at 128 MiB
  moves the most between runs: 4.4, 43.6, 22.7 and now 4.7 ms on four
  classes of machine, so the 3.8× of the diff to a file at 128 MiB rests
  on that spread. The results keep only the median and the 90th
  percentile, not each sample. The memory ratios at 1 and 10 copies (1.0
  to 1.5×) are within what another run could move; those at 100 copies
  (2.3 and 5.7×) moved by less than 0.1 across the last three runs.
- **What a snapshot size means.** Rhizo's snapshot size is the bytes it
  holds: its heap bytes plus the frames it refers to. Its diff size is
  its heap bytes alone: the records and sections it adds, the pages it
  copied among them. Its diff file size is the bytes of the file
  `rhizo save --since` would write. Firecracker's sizes are the files it
  wrote.
- **Not yet measured:** gVisor checkpoint and restore, a CPython agent,
  AArch64 and parallel restores (tasks 7.1 to 7.3 of change
  `add-vm-comparison`).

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
