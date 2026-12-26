# Design

The comparison exists to be believed by someone who would rather run
Firecracker. Every choice below is made for that reader: the same
program, the same machine, the same run, the same resources, and the
costs on Rhizo's side that a VM does not have reported as plainly as the
ones it does.

## D1. What is compared (decided by the coordinator)

Five operations, the same workload on both sides, on the same runner, in
the same run, with the same vCPU count and guest memory:

| Operation | Rhizo | Firecracker |
|---|---|---|
| Cold start until the workload answers | spawn a cell from its executable, wait for `agent-ready`, send a request, wait for the answer | launch Firecracker with a config file, boot Linux, same three steps |
| Suspend | `Host::suspend` of the cell | `PATCH /vm Paused` and `PUT /snapshot/create`, full; and diff where supported (D13) |
| Resume until the workload answers | `Host::resume` of the snapshot, request, answer | a new Firecracker process, `PUT /snapshot/load` with `resume_vm`, request, answer |
| Fork: N copies of one saved state (N = 1, 10, 100) until every copy answered | `Host::spawn_from_template` N times from a frozen template | N Firecracker processes restoring one snapshot, its memory file mapped privately (`File` backend) |
| Memory per instance at density N | the VM's host PSS divided by N, and the kernel's own bytes per cell | the PSS of the N Firecracker processes divided by N |

Each figure is reported as a median, a 90th percentile and a number of
runs, with the runner's class (`bench`'s `runner` object).

## D2. The workload (decided by the coordinator)

`cells/c/agent_state.c`, linked statically with the system glibc, the way
every C cell is built. Argument: its state in MiB (default 1). It
allocates the state with `malloc` and writes every 64-bit word of it
with a pattern (no zero page, nothing a snapshot can skip), prints
`agent-ready <MiB>`, then reads its standard input; for every newline it
reads it computes a digest of one word of every page of its state, writes
one byte of the state (a request changes the agent's memory, as real ones
do) and prints `agent-answer <n> <digest>`. At end of file it exits 0.

16 MiB (a small agent: an interpreter and its context) and 128 MiB (a
large one) are measured. The same file is the cell and the guest's
`/init`; the state size reaches Linux's `/init` as its argument (after
`--` on the kernel command line).

A CPython variant would be closer to a real agent, but CPython is built
only natively and CI does not build it: a later task (D15).

## D3. The request channel: standard input on both sides

Both sides receive the request on standard input and answer on standard
output, so the program does not know where it runs:

- Rhizo: the cell's host input pipe (`Fs::host_input`, `Host::input`) and
  its captured output, inside the kernel.
- Firecracker: the guest's serial console. `xtask` writes `go\n` into
  Firecracker's standard input, which the emulated 8250 UART delivers to
  `/dev/console`, `/init`'s standard input; the answer comes back the
  same way. The line discipline echoes the request; the parser ignores
  it.

The serial path is slow (a VM exit per byte) and Rhizo does not pay it.
So the comparison also reports `request_us`, one request to an agent
already running, on both sides: Firecracker's restore-until-answer can be
read against it, and nobody has to guess how much of it is the UART. A
vsock or network channel would be faster on Firecracker and was not
chosen: it needs a guest agent and a host socket protocol, more code than
the comparison itself, for a constant the request figure already shows.

## D4. Firecracker's side (decided by the coordinator)

Firecracker v1.15.1 (Apache-2.0) and Firecracker's published CI guest
kernel, Linux 6.1.155, are downloaded at run time from pinned URLs and
checked against their SHA-256 (`xtask/src/tools.rs`, already used by
`bench`). The guest's root file system is the initramfs `xtask` already
writes for its reference guest (`refguest.rs`): `/dev/console` and the
workload as `/init`. Linux is GPL-2.0: the kernel is only a downloaded
test fixture, never committed, never copied from, never linked with.
No new Rust dependency.

## D5. Tooling, not a gate (decided by the coordinator)

`cargo xtask compare` (host only) and `.github/workflows/compare.yml`
(`ubuntu-24.04` with KVM, `workflow_dispatch` and weekly). The workflow
uploads `compare-results.json` and the Markdown table as an artifact and
writes the table into the run's summary. It is not a gate: it never fails
on a figure, and it never reads or writes `bench/baseline.json` (a
hotspot). Results and the method live in `docs/comparison.md`.

## D6. Rhizo's measurement in a file of its own (decided by the coordinator)

The Rhizo side is a cell benchmark in `kernel/src/cell/bench/compare.rs`,
selected by `bench=compare mib=N` on a `bench-cell` kernel, the way
`bench=laptop` selects the laptop workload. It uses the host's public
operations only. It does not touch `kernel/src/cell/{live,sched,host}.rs`,
the snapshot format version or the control protocol version.

## D7. One word per page

Each answer reads one 64-bit word of every page of the state. A lazy
restore (Firecracker's `File` backend, Rhizo's lazy resume) looks free
until the memory is used; an answer that touches every page makes each
side pay for bringing its state back, which is what an agent resumed to
work does. Reading every word instead would add the same compute to both
sides and hide the difference in noise; reading nothing would let a lazy
restore win by doing nothing.

## D8. Where the clocks are

Rhizo's operations are timed inside the guest with the kernel's counter
(as every cell benchmark is); Firecracker's are timed on the host with a
monotonic clock, from just before the process is spawned (or the API
request is sent) to the line read from Firecracker's standard output.
Firecracker's figures therefore include starting a process and the serial
path (D3); Rhizo's include neither, because a cell does not need them.
That asymmetry is the thesis, not a bias, but it is stated next to the
numbers. The Rhizo VM's own boot until its kernel is ready (host clock,
launch to ready marker) is reported as `boot_us`: it is paid once per
machine, not per agent.

## D9. The same machine shape on both sides

One vCPU and 512 MiB of guest memory for every VM: the Rhizo VM (which
holds every cell, its template and its snapshots) and each Firecracker
VM (which holds one agent). 512 MiB is the smallest round size that
holds the 128 MiB agent, its snapshot and 100 forks in one Rhizo VM.
Both VMs run under the same Firecracker binary on the same runner; only
the guest differs. Each state size gets fresh VMs, so no measurement
inherits the memory of another.

Rhizo's VM is booted three times per state size; each boot measures every
operation (several samples of each, printed one by one), and the figures
are summarized over all samples of all boots.

## D10. Host memory: PSS, sampled at marks

Guest memory a VM touched stays resident on the host until the VM ends
(no balloon on either side). So:

- Firecracker: after the N copies answered, `xtask` sums `Pss:` of
  `/proc/PID/smaps_rollup` over the N processes. Pages of the snapshot's
  memory file that a copy only read are shared through the page cache
  and counted once in all; pages it wrote are its own.
- Rhizo: the kernel prints `rhizo-mark compare-fork-N` once the N copies
  answered and waits 200 ms before going on; `xtask` reads the same
  `Pss:` of the Rhizo VM's Firecracker process when the mark arrives
  (marks already carry the VMM's CPU time, change
  `add-reference-workloads`). N rises from 1 to 100 within a boot, and
  copies are killed between steps, so the VM's resident memory at each
  mark is its high-water mark at that N: the kernel, its embedded cells,
  the template and the N copies. The kernel's own count (free memory
  before minus after the N copies, divided by N) is reported beside it.

Per instance means the whole host cost divided by N, fixed costs
included: one Rhizo VM's kernel against N guest kernels.

## D11. Fork is sequential on both sides

Each copy is made and answers before the next one starts, on both sides:
a 1-vCPU Rhizo VM cannot run copies in parallel, and launching N
Firecracker processes at once would measure the host's spare cores. The
figure is the total time for N. Firecracker would gain from a parallel
launch on a multi-core host, and Rhizo from more vCPUs; both are a later
task (D15).

## D12. Snapshots stay in memory

Firecracker writes its snapshot into a file under `target/`; the page
cache keeps it, and nothing calls `fsync`. Rhizo's snapshot is in the
kernel heap. Both restores therefore read memory, not a disk. The first
Firecracker restore after the snapshot is dropped (as `bench`'s
`snapshot.restore_ms` does). A restore from a cold disk is slower on
Firecracker and not measured.

## D13. Diff snapshots

Firecracker v1.15 takes diff snapshots of only the pages written since
the last snapshot when the VM tracks dirty pages (`track_dirty_pages`).
Dirty tracking costs the guest some speed, so it is enabled only on boots
of their own: a full snapshot, the VM resumed, one request, pause, a diff
snapshot (`suspend_diff_us`, `diff_bytes`, the allocated blocks of the
sparse file). Restores always load the full snapshot: a diff must be
merged into its base first. When Firecracker refuses a diff snapshot, the
reason is listed as skipped. Rhizo has no diff snapshot; its suspend
writes the whole cell every time.

## D14. Results and their table

`compare-results.json` has `bench`'s shape (`environment`, `date`,
`kvm`, `runner`, `metrics`, `skipped`), so the same readers work on it.
Metric names are `compare.<MiB>mib.<operation>` with guest `rhizo` or
`linux` and VMM `firecracker`:

| Operation | Name | Unit |
|---|---|---|
| Cold start until the answer | `cold_us` | µs |
| One request to a running agent | `request_us` | µs |
| Suspend | `suspend_us` | µs |
| Diff snapshot (Firecracker) | `suspend_diff_us` | µs |
| Snapshot size | `snapshot_bytes` | bytes |
| Diff snapshot size (Firecracker) | `diff_bytes` | bytes |
| Resume until the answer | `resume_us` | µs |
| Fork of N copies until all answered | `fork_<N>_us` | µs |
| Host memory per instance at N | `host_bytes_<N>` | bytes |
| Kernel memory per cell at N (Rhizo) | `cell_bytes_<N>` | bytes |
| Rhizo VM boot to ready | `boot_us` | µs |

Firecracker's snapshot size is the memory file's allocated blocks plus
the state file. The Markdown table puts each operation on a row with
Rhizo, Firecracker and their ratio, per state size, "—" for anything not
measured.

`cargo xtask compare --vmm <vmm>` runs Rhizo's side on another VMM (QEMU
without KVM, for development); Firecracker's side then still needs KVM
and is listed as skipped where it cannot run. Its results say which VMM
measured them.

## D17. Snapshots through files on the host (task 7.4)

Rhizo's "Suspend", "Diff snapshot" and "Diff saved as a file" rows stop
in the Rhizo VM's memory, while Firecracker's write files to the host.
Their ratios (tens of thousands of times for suspend) compare different
work. This decision adds rows where both sides do the same work: a
snapshot written to a file on the host, and an agent brought back from
that file until it answers.

- **The Rhizo side** is a control kernel (`control` feature) in the
  same VMM and shape (D9), driven in-process by xtask's control client,
  as `rhizo` drives it, over the VM's socket device. Snapshots travel
  over TCP through the VM's network card, as `rhizo save` and
  `rhizo load` move them. The agent runs with its standard input from
  the host (`run` with `input`); a request is an `input` of `go\n` and
  ends when its answer is read from the cell's output.
- **What is timed,** on the host's monotonic clock (D8):
  - `file_suspend_us`: from the `suspend` request sent to the whole
    file written to a file under `target/` (page cache, no `fsync`, as
    Firecracker's, D12). It covers `suspend`, a tracked `save` and its
    bytes over TCP, and the write.
  - `file_diff_us`: after one more request, the same with a `save` since
    that tracked save: the diff file.
  - `file_resume_us`: the agent killed; from reading the whole file to
    the answer. It covers the read, `load` and its bytes over TCP,
    `resume`, and one request.
  - `file_snapshot_bytes` and `file_diff_bytes`: the two files' sizes.
- **Firecracker's figures are the ones it has:** its full snapshot, diff
  snapshot and restore already write and read files on the host. They
  are reported again under the new names, so each row puts the same work
  side by side.
- **What still differs, stated beside the rows:**
  - Rhizo's figures include the control channel and TCP through a
    virtual network card. Firecracker's include an API request over a
    Unix socket, and for the restore a new process.
  - Rhizo's whole file holds the agent's pages. Firecracker's holds the
    VM's 512 MiB of memory (sparse) and its device state.
  - Rhizo's VM is already running; a Firecracker restore starts one.
- **Samples:** `SAMPLES` rounds per boot of the control kernel, on
  `--runs` boots, a new agent each round. The whole file loaded is the
  round's own. Every answer must carry the agent's digest (D7).
- **The control kernel** needs the VM's network card. On Firecracker
  that is a tap device (`sudo -n`), as the `control` test step has on
  CI. Where none can be made, these rows are listed as skipped with the
  reason, and the other rows are still reported.
- **Not a gate,** as all of `compare` (D5). It changes no hotspot: no
  kernel code, no format or protocol version, no baseline.

## D18. The agent in CPython (task 7.2)

The C agent shows what the two systems cost around a program that does
almost nothing between requests. An agent written in Python carries an
interpreter: tens of MiB of executable, standard library and heap
around the same state. This decision runs it on both sides.

- **The program** is `cells/python/agent_state.py`, in the CPython cell
  (`add-cpython`): the C agent's protocol and its digests. It writes
  every word of its state, a page pattern copied over all of it and then
  the first word of every page set to the word the C agent holds there,
  so the digest of the first word of every page is the C agent's. Its
  answers are checked against the C agent's digest of the same size,
  with no tolerance.
- **Rhizo** runs it as a cell of the static CPython with its files (the
  standard library, the scripts in `/app`), from `bench=compare
  agent=python mib=N`; the operations are the C agent's (D6).
- **Linux** runs the same static CPython and the same files in the
  guest's initramfs, with `rdinit=/usr/bin/python3` and the script and
  its size after `--`: CPython is the first process, as the C agent is.
- **Names:** `compare.<MiB>mib.python.<operation>`, the same operations;
  the table has a section per size for it.
- **Not here:** the rows through files (D17): the control kernel does
  not carry CPython.
- **Where CPython is not built** (`RHIZO_CPYTHON_SRC` unset), the rows
  are listed as skipped with the reason. The workflow fetches the pinned
  CPython (PSF license) as `bench` does and restores its build from the
  cache `bench` fills on main; a miss builds it in the job.
- **Order:** after every row of the C agent, so those are measured as
  before.

## D15. Later

- gVisor: `runsc checkpoint` and `runsc restore` of the same program
  (decided by the coordinator: not in the first pass).
- A CPython variant of the agent, where CPython is built (D18).
- Firecracker restores launched in parallel, and a Rhizo VM with as many
  vCPUs as the host has cores.
- A Rhizo snapshot exported to a file, against Firecracker's file (D17).
- AArch64, once Firecracker's AArch64 build is pinned on a runner with
  KVM.

## D16. Where the requirements go

The coordinator asked for a delta of the benchmark specs. The requirements
go to `comparisons`, the capability that already "defines how Rhizo is
compared with existing isolation mechanisms" (Firecracker restore, Linux
processes, CRIU, gVisor); `benchmarks` is about `cargo xtask bench` and
its gate, which this change leaves alone.
