# Design

## Context

The figures in the proposal come from the diagnostic branches `diag-main`, `diag-ir` and `diag-only`: bench runs 51405935040, 51402029792 and 51402035261. Each kept one bit per 2 MiB block that had been reported. A report of a block whose bit was already set counted as "reported a second time". After a workload, a reported block holding an allocated frame counted as "in use again".

## D1. Measure, then choose (no code of A or B before the figures)

**The runs.**
- At least 3 bench runs of each of A, B and C, on `intel-xeon-6975p-c`, the class CI gates on. Three runs show each option's own spread, which one run cannot.
- The two counters need one run per option: on main they came out the same in each of 20 VMs.
- Each option gets its own branch, because runs on the same branch cancel each other. Runs are dispatched one round at a time.
- A run that lands on another class is kept, but not used for the choice. Another run is dispatched until each option has 3 runs on that class.

**The choice (decided by the coordinator).** B is the default. A is chosen only if B shows a cost in the gated timings that A does not: a median outside main's own spread on that class, where A's is inside it. C is kept only if both cost more than it does.
- The reason is what A means for a real host. A VM where one agent always works never goes quiet for a second. So with A, it keeps backed the memory of every cell that ended, the thousand forks of the metric included, for as long as that agent works. For us, a VM that never goes quiet is the common case.

**The spec deltas** are written for B, the default. If A is chosen, task 1.3 rewrites the `physical-memory` delta to remove the running path, before any code.

**The result (task 1.3): B, decided by the coordinator by the rule above.**
- **The runs.** Bench run 51520332261 on the probe branches `probe-stays-free-{a,b,c}`, x86_64. One job per machine ran C, A and B in turn, 3 rounds each, so each comparison is within one machine. The machines were `intel-xeon-6975p-c` (the gated class), `intel-xeon-platinum-8573c` and `amd-epyc-9v45-96-core-processor`. The figures are medians of 3 against C on the same machine, over the four VMMs.
- **`workload.numpy_warm_us`.** A and B within ±1.4 % on 6975P-C, inside C's spread; within +1.4 to −2.8 % (A) and −0.7 to +4.8 % (B) on 8573C; within ±2.1 % on 9V45.
- **`workload.agent_fork_us`.** A from −8.1 to +2.3 %, B from −7.7 to +2.5 %: both are mostly faster than C, by up to 8 % on Firecracker.
- **`cell.suspend_p90_us`.** On 6975P-C, B's median is inside C's spread on every VMM (Firecracker, µs per round: C 12.5, 12.2, 25.8; A 13.9, 13.3, 13.3; B 28.2, 14.4, 13.4).
- **The cost B shows.** On Firecracker on the EPYC 9V45, `cell.suspend_p90_us` is +1.8 µs (+25 %) in all 3 rounds (C 7.9, 7.2, 7.2; A 7.6, 7.5, 7.7; B 9.2, 8.2, 9.0), and A's is not. The other VMMs on that machine, and the other machines, show no such pattern. It is not on the gated class, so by the rule it does not choose A.
- **Why B could touch a suspend at all: not known.** A suspend frees frames in bulk, and `report_if_due` runs after it. In C a report then runs and starts a new period. In B, while the period is shorter than `QUIET_NS`, each later call takes the frames lock, reads the clock and returns. That is tens of nanoseconds, not 1.8 µs. A whole report, which B makes larger and less often, takes up to about 1 ms (`longest_running_report_ns`) and would move the p90 by far more than 1.8 µs. So the cause is not shown by these runs.
- **The counters**, the same on the three machines. C: `reported_blocks` 92 to 93, `again_blocks` 32. B: 72 to 73 and 12 (on the 9V45 some VMs 51 to 52 and 0). A: 51 to 52 and 0, with `longest_running_report_ns` 0. So B cuts the blocks reported a second time from 32 to 12.
- **`density.busy_backed_bytes`.** C: 2.1 MiB, 4.3 MiB on Firecracker. B: the same as C, but 1.3 MiB on Firecracker. A: negative, −8 to −31 MiB.
  - With A nothing is reported while busy. The negative figure says the quiet path gave memory back inside the 10 s, so a CPU did go quiet for a period in this workload.
  - **So the metric does not show the case D3 meant for A**, a VM that never goes quiet. That case stays unmeasured: these runs neither confirm nor rule out what A would keep backed there.
- **`density.returned_bytes`.** The same for the three options (20.0 MiB on QEMU and Cloud Hypervisor, 19.3 MiB on Firecracker).

**What is not settled by this.** The host's time per fault. The figure that stands in for it is the count of blocks taken again, multiplied by 512 first touches.

## D2. The counters

- `REPORTED`, which exists, and `AGAIN`: a block reported while its bit in a 64-bytes-per-GiB bitmap is set.
- The bit is set when the device has used the report.
- Printed in the `rhizo-balloon` line that `xtask` already shows (`longest_idle_look_ns`, `longest_running_report_ns`). Shown, not gated: the counts follow the benchmarks' order, not the code's speed.
- On main the counts were the same in every one of 20 VMs. A change in them is a change of behaviour, and the pull request that makes it says so.
- **Where the rest of the forks' memory is.** `density.returned_bytes` gave back 16 of the 22 MiB the forks took (TCG, one run). The `rhizo-returned` line also splits what the forks took, each part counted on its own: not free again (`held_bytes`, the kernel heap's pages among it as `heap_bytes`), reported between the marks (`reported_bytes`, the balloon's count), freed into blocks partly in use (`broken_bytes`), and in whole blocks left unreported (`unreported_bytes`). `other_bytes` is what the four leave out, 0 unless something else took or gave back memory meanwhile. Shown, not gated.
- **First figures** (x86_64 microvm, TCG, two rounds in one boot). In the second round the forks took 19.7 MiB: 16.0 MiB reported, 3.48 MiB freed into partly used blocks, 0.19 MiB held (all heap), 0 left unreported, 0 other. Held was 2.11 MiB in the first round, so it follows the most cells alive at once (the heap kept for them), not the cells ever made. The gap to the 90 % target is the blocks partly in use: where their long-lived frames come from is studied first (decided by the coordinator), and reporting at 4 KiB only if that does not reach it.

## D3. `density.busy_backed_bytes`

- The harness of `density.returned_bytes` (task 3.2 of `park-idle-cells`) reads the VMM's proportional set size.
- This metric reads it after 1,000 forks of an idle template have ended. Meanwhile one cell allocates and frees 8 MiB every 50 ms for 10 s, so no CPU idles for a period and the quiet path does not run.
- C and B give memory back during those 10 s, and A does not.
- **The peak, and the most A can lose here.**
  - The VM peaks with the 1,000 forks live: about 28 MiB of their own (`density.cell_bytes`, about 28.5 KiB a fork), on top of the template and the busy cell's 8 MiB.
  - At the end, the forks' memory is free, and so is the busy cell's 8 MiB between two of its rounds.
  - So A can keep at most about 28 MiB backed that B and C give back. The busy cell's own 8 MiB is reused every 50 ms, and no option should report it.
- **This is one workload.** It shows the case where A looks worst: a burst that ended, beside work that never stops. It does not show a VM whose peak is its steady state.
- Lower is better. Its baseline comes with the pull request that adds it, in the next baseline pull request.

## D4. The kernel heap's runs at the top of memory

- **What broke the blocks.** A diagnostic branch tagged each frame with the caller that took it. After the forks were killed and reported, the frames in use inside 2 MiB blocks that had been whole before the forks were the kernel heap's runs of several pages: 28 frames in 2 blocks, which left 3.9 MiB unreportable. A run is taken by `alloc_contiguous`, which starts at the lowest free frame, inside the blocks the forks had just freed. The heap's single pages already came from the top (`alloc_high`).
- **The change.** The heap takes its runs with `alloc_contiguous_high`: the highest free run within the 128 bitmap words (32 MiB) below the highest free frame, otherwise the low search as before. A run inside a word is found with a few shifts (`run_of`), not a pass over its bits. The cost is bounded whatever the memory's size: at most 128 word reads, about 0.35 µs at 256 MiB, 8 GiB and 64 GiB (host, worst cases measured), against 15 ns for the low search with its hint; 13 ns when the top has room.
- **Where the window starts.** At the highest word with a free frame. Full words above it, left by other allocations or by the heap's own runs, are passed once and the start is lowered past them, as `alloc_high` does: otherwise, after 32 MiB of runs with no single page in between, every run would look through full words only and go low. That pass is not bounded by the window, but each full word is passed once until a frame above is freed again, which moves the start back up to that frame.
- **Who calls it.** Only the heap's page source, for allocations above its size classes. A cell can make it run often through system calls that allocate large kernel buffers, so the bound matters, under the frames lock.
- **Runs that stay low.** The virtio queues (`disk`, `wire`, `vsock`, `balloon`) take `alloc_contiguous` once at boot, before any cell, so they sit below the memory cells use and break no block a cell frees. Kernel stacks and page tables take single frames.
- **Where the window falls short.** With the top 32 MiB held full of scattered pages (every other frame in use), every run goes low again and a round reports what main does: 81 % and then 71 %. The window keeps the cost bounded; memory fragmented at the top that long is not what the heap's own pages leave.
- **Not done.** Taking the heap's single pages first in blocks partly in use (`alloc_high`) was measured too and left out: the runs alone reach the target.
- **Figures** (x86_64 microvm, TCG, four rounds of 1,000 forks killed and reported in one boot). Free memory after each round against before the first: 240,468 KiB before; 240,276, 240,220, 240,108 and 240,108 after. So at least 98 % of the 20 MiB each round's forks took came back. On main, from the second round on, 71 % was reported (14.0 of 19.5 MiB), with 5.5 MiB freed into blocks partly in use. The whole free blocks stay as they were (116 → 115), against 115 → 112 on main.

- **What it costs, and why it stays.** The runs at the low end again, against main at d7d6c1d with them at the top: main's own whole bench on both kernels, in turns on one machine, two pairs on each of six (run 52435871142). Below, change by taking the runs low; the times are means over the pairs.

  | Machine | `workload.agent_fork_us`, all VMMs | the same, Firecracker alone | `laptop.resume_us`, QEMU and Cloud Hypervisor | `laptop.resume_us`, Firecracker |
  |---|---|---|---|---|
  | 8573C | 1,889 → 1,851 us | 2,001 → 1,931 us | 13.5 → 20.9 us | 29.5 → 154.0 us |
  | 8573C | 2,143 → 1,987 us | 2,246 → 2,046 us | 13.8 → 21.3 us | 30.2 → 160.2 us |
  | 6975P-C | 1,558 → 1,476 us | 1,595 → 1,546 us | 12.3 → 17.1 us | 36.0 → 214.7 us |
  | 7763 | 1,504 → 1,492 us | 1,603 → 1,561 us | 7.5 → 10.2 us | 28.6 → 188.8 us |
  | 7763 | 1,554 → 1,494 us | 1,646 → 1,569 us | 7.7 → 10.4 us | 29.0 → 191.1 us |
  | 9V74 | 1,289 → 1,318 us | 1,334 → 1,350 us | 7.3 → 10.7 us | 26.0 → 164.0 us |

  | Figure, the same on all six | Runs at the top | Runs low |
  |---|---|---|
  | `density.busy_backed_bytes` | about 0; 0.95 MB on Firecracker | 6.3 MB |
  | `density.returned_bytes` | 16.8 MB; 16.5 MB on Firecracker | 16.8 MB; 15.6 MB on Firecracker |

  So the runs at the top cost an agent's freeze, its three forks and the first run of the three 1 to 7 % on five of the six machines, on Firecracker as elsewhere (on the 9V74 they were 2 % faster, and noise is not ruled out there). That is their known price; its cause was not found. They save each lazy resume of a suspended agent 3 to 8 us, and 125 to 180 us on Firecracker, where they pay for themselves; on QEMU and Cloud Hypervisor alone the forks weigh more. A busy VM also gives back some 6 MB more. The cause of the resume's gain is a guess, not measured: a low run lands in blocks just given back to the host, which has to back them again.

## D5. What the heap's runs at the top cost a suspend

The first large run lands on memory the host has not backed yet. In the
benchmark that run was the export of the second suspend's snapshot (8 MiB):
it wrote no new frame before D4 and 1,626 after it, and the suspend that
followed took 3 to 9 us longer on Firecracker, on three classes. With no
export in between, or with the run written beforehand, the difference is
gone. No suspend writes a new frame itself.

A user sees one slower suspend after the first large copy in a VM. The
kernel stays as it is: runs from memory used before would go back into the
blocks cells free, which D4 ended; a run kept ready would hold 8 MiB for
one use; writing it on an idle CPU would make the host back memory nobody
asked for. The benchmark times its suspends before its exports, so that
they say what a suspend costs, and prints the one after the first export
beside them, without a gate.

An eager resume used to follow an export too, and reads 35 to 47 % less
now on four classes: what is measured changed, no resume got faster.
On `intel-xeon-6975p-c` the 90th percentile of the suspends stays about
20 % above 21 December: this order does not explain that.

## Alternatives

- **Report on the running path only past a fraction of free memory.** That needs a threshold to size per VM, and it still reports the gap between two rounds.
- **Keep reported blocks last in the allocator's order.** That changes the allocator's hot path and its order (`reuse-freed-frames`, D1), which this avoids.
