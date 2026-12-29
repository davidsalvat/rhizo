# Design

## D1. Where an idle cell's memory goes (measured)

Method: the `cell.idle_bytes` benchmark (1000 forks of a template of
`idle`, each run into its sleep, second of two rounds), with a temporary
instrumented `bench-cell` kernel that was not committed. It counted:

- the net kernel-heap allocations by size during the round;
- the heap's pages;
- the free memory after the forks and again after their first run;
- one fork's page-table frames and memory meter.

Run on `qemu-microvm` (x86_64) and `qemu-virt` (AArch64) on main at
3b1bcff. Sizes from `size_of`: `Live` 1,408 B, of which `Cell` is
992 B (`Threads` 896, one thread's `Registers` 816 with `FpState` 528);
`Fs` 8 B (an `Arc` shared with the template); `Abi` 136 B.

| | x86_64 | AArch64 |
|---|---:|---:|
| `cell.idle_bytes` (measured) | 21,708 | 20,615 |
| after the forks, before any child ran | 5,279 | 4,186 |
| added by each child's first run | 16,429 | 16,429 |
| kernel heap pages added per 1000 cells | 300 | 33 |
| net heap allocations per cell | one of 1,408 B | one of 1,408 B |
| page-table frames reachable from one fork | 7 | 7 |
| frames on that fork's memory meter | 1 | 1 |

Ranked breakdown per idle cell, in steady state:

| # | What | Bytes | Share |
|---|---|---:|---:|
| 1 | The 3 tables on the path to the page the cell writes, copied on its first write (x86_64 PDPT, PD, PT; AArch64 L1 to L3) | 12,288 | 55 % |
| 2 | The fork's own root table (PML4; AArch64 L0) | 4,096 | 18 % |
| 3 | The page it writes (its stack), copied on write | 4,096 | 18 % |
| 4 | Its record, `Live` (1,408 B served from the 2,048-byte heap class) | 2,048 | 9 % |
| 5 | Files, sockets, handles, grants, tree node, scheduler entries | ~0 | |
| | Total | 22,528 | |

The measured figures are lower than 22,528 by the heap's free blocks that
the first round left. That slack is 1,228 B per cell on x86_64 and 135 B
on AArch64, so the record (row 4) is the only figure that depends on
what ran before. `density.oom_cells` (46,201 cells in a 1 GiB VM, about
22.7 KiB each with the kernel's own memory) agrees.

Other figures:

- **The snapshot of an idle cell** (`cell.suspended_bytes`, 5,383 B) is
  the stack page copied into the heap (4,096 B) and 1,287 B of records.
- **`density.cell_bytes`** (about 30.6 KB) is busy workers with sockets
  and files. It is not broken down here: W5 starts with idle cells,
  which is what "thousands of mostly idle agents" costs.
- **Metering gap.** Of the 5 frames, the cell's memory meter counts 1.
  Copy-on-write copies are not metered (design D1 of `add-cell-quotas`).
  Metering them was tried in #203 and charged forked parents twice.

## D2. Levers, with their estimated gain

| Lever | Gain per idle cell | Idle cells per GiB (from ~46 k) | Cost | Hotspots |
|---|---:|---:|---|---|
| **Park: free the tables of a waiting cell, keep its frames in a list** | 22.5 → ~6.2 KiB | ~165 k (3.6x) | Rebuild on wake: a fork-like table share plus one fault per private page (~2 to 5 µs) | `Live`, `Host`, waiting set |
| Compress the private pages of parked cells (a stack page is mostly zeros) | ~6.2 → ~2.5 KiB (estimate; not measured yet) | ~400 k | Decompress on wake (µs per page) | snapshot format if stored in snapshots (v15+) |
| Shrink `Live` to the 1,360-byte class (48 B less), or add a 1,408 class | 2,048 → 1,360 B on every live cell | +3 % | none | `Live` |
| Share the path tables between forks | none for a cell that writes: hardware needs every table on the path to a changed entry private | | | |
| Have the host suspend idle cells (exists) | 22.5 → 5.3 KiB | ~190 k | Host-driven: timers and sockets do not wake a suspended cell | none |
| Meter copy-on-write copies | none (fairness) | | Tried in #203 | `Live` |

Parking takes the suspend figure without its limit: the cell stays in
the scheduler, woken as a live one is. It is the first step because it
removes 73 % of the cost, and every later lever builds on the parked
form.

## D3. The parked form

A parked cell keeps its `Live` record (threads, files, waits, meter,
place in the run structures). Its address space becomes a `Parked`
value instead of a root table:

- **The template** whose tables it shared, when it is a template copy.
  Templates are frozen, so their tables do not change.
- **A sorted list** of its own leaf entries (virtual page, frame, flags),
  16 B each, holding the frames' references. Large and huge pages are
  one entry each.

Parking walks the cell's own half once: own leaf entries go into the
list, own tables are freed, shared tables are dropped with their
references. Nothing is copied. An idle template copy keeps 1 entry
(16 B) instead of 4 tables (16 KiB). A cell that owns all its tables
(not a template copy) keeps one entry per mapped page: 16 B against
4,096 B of table per 512 pages, about 2x smaller for dense mappings and
much smaller for sparse ones.

Unparking builds a root table, shares the template's lower tables again
(as `spawn_from_template` does), and installs the list's entries. That
copies only the paths the list needs. The frames are the same, so no
page is copied and contents cannot diverge. The lazy resume of
snapshots already restores pages on first touch (`OnDemand`), and
installing lazily from the list reuses it.

## D4. When to park

- **On request.** `Host::park(id)` parks a cell that has no runnable
  thread (the condition `Host::sleeps` checks, extended to descriptor
  waits).
- **Under memory pressure.** When free memory falls below a watermark (a
  number of frames, not a time), the host parks waiting cells before it
  refuses memory: cells waiting without a deadline and those whose
  deadline is furthest first, as they are the least likely to wake soon.
  The scheduler's waiting set already orders sleepers by deadline
  (requirement "Sleepers found without a search"). No wall-clock read
  in core logic.
- **Never** a running or runnable cell, a frozen template, or a cell
  that another CPU runs.

Waking is unchanged for the waker: deadlines, socket changes and host
wake-ups name the cell as before. The scheduler unparks a cell when it
picks it to run. Suspending a parked cell unparks it and captures from
its tables, so there is a single capture path and the snapshot format
does not change (decided by the coordinator, in task 2.1).

**As implemented in task 2.1.**
- Every host operation that takes a cell out of the scheduler (suspend,
  fork, freeze, kill, input) first unparks it in place, under the host's
  lock, and then works on its tables as before. Suspend therefore
  captures from the rebuilt tables, not from the list; the snapshot is
  the same.
- Short of memory for the tables, the cell stays parked and the
  operation finds no live cell.
- A parked cell whose tables do not fit when it is picked ends as a
  fault on memory does (it waits since `wait-for-parked-tables`). A parked cell that ends with its host gives
  back its list's references without being unparked
  (`Parked::release`).
- The check on the pick costs 4 instructions per switch on x86_64
  (`cell.switch_insns` 868 to 872). The check stays on the pick because
  deadline wakes happen inside `rhizo-sched`'s `next`; the `ci` baseline
  moves to 872 (decided by the coordinator).

**As implemented in task 2.2 (decided by the coordinator).**
- The watermark is 1,024 frames (4 MiB) above what cells may not take
  (the kernel's reserve and what reserved domains have set aside). An
  allocation for cells that leaves less sets a flag; the host looks at
  it when it files a cell into the scheduler (one load and a test), so
  busy cells' paths do not change.
- With the flag set and memory still low, the host parks waiting cells
  in the order `rhizo-sched` gives them (`least_urgent`: waiters
  without a deadline, then sleepers and waiters by deadline, the
  furthest first) until memory is above the watermark. If every waiting
  cell is parked and memory is still low, it parks each cell as it is
  filed from then on, with no search, until memory is above the
  watermark again: the search runs once per episode, not once per
  allocation, which with 100,000 sleepers would be quadratic.
- Cells with a memory limit are never parked under pressure: what their
  limit leaves is set aside for them (design D4 of `add-cell-hierarchy`),
  and tables they gave back would go to the others, so they could not
  take them again when memory is full (`a_reserved_root_keeps_its_memory`
  and `differential_colluders` found it). They are still parked on
  request.
- Ending a parked cell (kill, the end of a subtree) no longer unparks it
  first: it gives back its list, so it ends with memory full too.
- A parked cell whose tables do not fit when it is picked still ends as
  a fault, as in task 2.1 (it waits since `wait-for-parked-tables`): with memory exhausted, a cell woken from
  parking may be refused, as a live cell's next write would be. Taking
  its tables from the kernel's reserve was tried and dropped: woken
  cells then faulted on the first page they wrote instead.
- `Host::park_under_pressure(false)` turns it off for one host: the
  out-of-memory push behind `density.oom_cells` runs that way, as
  before parking, and `density.oom_parked_cells` (task 3.1) with it on.
- In `pressure_parks_waiting_cells_before_refusing` (12 MiB left to
  cells), copies of a sleeping cell fit 3.8 times as often with
  parking as without on AArch64 (1,275 against 338) and 3.7 times on
  x86_64 (1,249 against 334), and every one wakes on its deadline once
  the memory held is given back.

**Short of memory for its tables.** A parked cell gets its tables back
when it runs, or when the host takes it for an operation; if they do not
fit, it ends as a fault when it runs, as at its deadline. First built,
a host wake-up (`Host::wake`) or a signal from another cell
(`post_notice`) took the cell like any operation: its tables did not
fit, the operation found no live cell, and the wake-up or the signal was
lost. In `memory_pressure_fails_cells_not_the_kernel` the flood leaves
memory full, `wake`'s `false` was not checked, and the cell slept its
hour: the 30 s stalls of issue #486. Now:
- `wake` changes only the cell's threads: it stays parked and runs next.
- A notice is decided from the cell's records alone
  (`Abi::notice_wakes`, which needs no tables): one it ignores, or that
  every waiting thread blocks and does not wait for, is posted into its
  records (pending, if blocked) and the cell stays parked and asleep, so
  a peer cannot make it run, and end for lack of memory, by signalling
  it. `SIGKILL` ends it there.
- One that wakes a thread may write its memory (a sleep's time left, a
  wait's `siginfo`): it is kept (`signals::KEPT`), and the cell runs
  next. Kept notices are posted, before any newer one, where a parked
  cell gets its tables back for real: `run_slice` and `Host::take`
  (outside the scheduler's lock, as posting takes `SHARING`), which
  `unpark`'s `#[must_use]` answer (`Unparked::Kept`) makes them do; the
  two looks at a cell's memory under that lock (tests and benchmarks)
  leave such a cell parked. A suspend goes through `Host::take`.
- The kept table is a `Notices`, as the senders' table is, with its
  bounds: standard signals kept for the same target and thread merge, at
  most `DIRECTED_MAX` naming a thread or real-time per target and
  `DOMAIN_NOTICES_MAX` per sending domain, and `push` reserves its room
  first. Past a bound, or with no room in the heap, the notice is
  dropped and counted (`KEPT_DROPPED`), as a full senders' table refuses
  with `EAGAIN`. Kept notices are taken out one at a time to be posted,
  so nothing is allocated while memory is short.
- A cell's kept notices leave the table only where it gets its tables
  back (posted) or where it ends (`sched::end`, dropped): a notice is kept
  while its cell is in hand, so it is in the table before the cell can
  run or end, and no sweep looks at the table while a CPU holds the
  cell.
- Ordinary slices pay nothing: the kept table is looked at only where a
  parked cell gets its tables back.

## D5. Later steps (not in this change)

1. **Compress parked private pages** (zero runs, then a fast LZ). This
   needs a measurement of the pages' compressibility first.
2. **`Live` in a smaller heap class.**
3. **Busy-cell figures** (`density.cell_bytes`) broken down the same
   way.

## D6. Hotspots and sequencing

The kernel part adds a parked state to `Live` (`kernel/src/cell/live.rs`)
and makes `Host` and the scheduler unpark a picked cell
(`kernel/src/cell/{host,sched}.rs`). These are hotspots, so that task is
sequenced after W3's open pull requests on them. The `rhizo-mm` page
list (taking a list from a page table and installing it back) is a
library task with host tests and touches no hotspot, so it can go first.
Snapshot format and control protocol: unchanged. A parked cell's
`rhizo ps` state would need protocol v6 and is left out.

## D7. Benchmarks

- **`cell.parked_bytes`** (deterministic): the `cell.idle_bytes` round
  with each child parked after its first run. Gate: at most 7,168 on
  both architectures.
- **`cell.unpark_us`** (timing, per VMM): a parked idle fork woken by
  the host until it runs. Target: at most 5 µs on `qemu-microvm`.
- **`density.oom_parked_cells`** (count, higher is better): the existing
  out-of-memory push with parking under pressure. Target: at least 3x
  `density.oom_cells` of the same run.

`cell.idle_bytes`, `cell.suspended_bytes` and every timing stay within
their gates. Parking does nothing while memory is above the watermark,
so the paths of busy cells are unchanged.

## D8. Free page reporting: frames given back to the host (task 2.3)

**Why.** Parking, suspending and ending cells free frames inside the VM,
but the host keeps backing them. The comparison with Firecracker found
memory a tie at one instance (29.0 against 29.5 MiB at 16 MiB of
state), and a suspended cell's memory stays in the VM
(`docs/comparison.md`). Once memory is touched, the VMM's resident size
only grows, even after a burst of cells has ended.

**Mechanism.** The kernel drives a virtio-balloon device that offers
only `VIRTIO_BALLOON_F_PAGE_REPORTING` (feature bit 5), with no inflate
or deflate.
- The kernel reports free 2 MiB blocks on the reporting queue, each as
  one device-writable buffer, as Linux sends them and QEMU reads them.
- The VMM discards their backing (`MADV_DONTNEED` or its equivalent).
- The kernel neither reads nor writes a reported block until the device
  has used the buffer.
- A block allocated again later is backed again by the host on first
  touch, as never-touched memory is today. It reads as zeros, or as
  what it held: the allocator never assumes either.

**What is reported.**
- The frame allocator keeps one "touched since reported" bit per 2 MiB
  block, set when a frame in it is freed (task 2.3 first set it on
  allocation: that cost 5 % of `cell.spawn_insns`, and missed a block
  whose frames were handed out before its last report and freed after).
- A block whose frames are all free and whose bit is set is reportable.
  Reporting clears the bit.
- Never-touched blocks are never reported.
- 2 MiB matches Linux's default reporting order and the VMMs' huge
  pages, and the bitmap costs 64 bytes per GiB.

**When.** There is no timer and no clock read (rule 2).
- A report runs when the free frames counted since the last one reach a
  threshold. The default is 16 MiB, in frames.
- It is checked where frames are freed in bulk: a cell's teardown, a
  suspend that frees its tables, a park.
- It is also run once on request (`balloon::report`), for tests and
  the benchmark.
- One report takes at most the queue's size in blocks; a long run of
  free memory takes several reports.

**Memory about to be reused is not reported.** As first built, a report
took every block touched since its last report as soon as 16 MiB had
been freed. Main's benchmarks then regressed on all four VMMs (issue
#259): `cell.suspend_us` from 8 to 10 µs to 35 to 159, its p90 from 11
to 18 to 40 to 255, `cell.snapshot_export_us` from 1,300 to 1,450 µs to
1,870 to 24,200 (Firecracker), `cell.resume_us` from under 1 µs to 10
on QEMU. A run of main with no balloon attached (bench run 51280517311)
put every figure back. Each round of a benchmark frees more than 16 MiB,
and the next one allocates the same lowest blocks again: the kernel
reported memory it was about to use, and each first touch then cost the
host an EPT fault and a zeroed page (a 4 KiB one on Firecracker).
- Rule: a report made as frames are freed takes only blocks that stayed
  free over a whole period, the time between two such reports. A second
  bit per block (64 more bytes per GiB) remembers that the block was
  freed before the last period started; a block freed again since is
  left out until a period passes without it being freed.
- Why this one: it needs no timer and no clock (rule 2), no reserve to
  size, and no change to the allocator's order or its hot path; the cost
  is one pass over the bitmap per report. The explicit report
  (`balloon::report`, which `density.returned_bytes` and the tests call)
  still takes every touched block.
- Limit, as first written: memory that stays free is given back one
  period later only while cells keep freeing, so memory freed as the
  last thing before the VM goes quiet would stay backed by the host
  until another 16 MiB is freed, perhaps never. Task 2.7 closes it:
  - a CPU about to idle with a block freed since the last period starts
    a period and takes a deadline one second later (`balloon::idle`,
    from the idle loop's `wait`, with the time passed in, rule 2);
  - when it ends, the blocks free over the whole period are reported,
    whatever was freed meanwhile: `take_aged` already leaves out a block
    freed again, which is the case of a benchmark's rounds. A cell that
    frees a page now and then (a heartbeat) holds back only its blocks;
  - one report of at most `REPORT_MAX` blocks per look, the CPU looking
    for work between two: after a large cell ends, a cell that becomes
    ready waits for one report, not for all. The state stays "due"
    while blocks are left, another CPU reports, or `ROOM` stops it;
  - the next period starts once none is left;
  - the report is not punctual. A CPU woken for something else within
    4 s of the period's end (`SLACK_NS`) looks then. Only one that
    nothing wakes so soon sets its timer, for the end of that slack.
    With the period's own timer, `laptop.idle_wakeups_per_s` went from
    1.0 to 2.0 to 2.5 (bench run 51299563238), since its agents free at
    each beat. Now a heartbeat costs no wake-up, and a machine with
    nothing to do gets one more in all, after the last frame freed. A
    report comes at most about 5 s after the frames were freed;
  - one CPU answers for a period: the first to ask arms its timer, and
    the others keep their own wakes, so CPUs that nothing wakes do not
    each wake for a report already made. Limit: if that CPU stays busy,
    the report waits until any CPU looks;
  - the decision is plain data in `rhizo_mm::quiet` (`Quiet::look`,
    `start`, `reported`), the time and the CPU passed in, tested on the
    host in every order. The kernel keeps it under one lock, so the end
    of a period, the next start and which CPU answers never interleave;
  - a VM with nothing freed never wakes for it (no timer), and one
    without the device pays one load.

**Short of frames during a report.** The blocks under report are out
of the allocator for as long as the device takes to use them. Another
CPU that finds frames short meanwhile was refused at first. A forked
cell's first write to a shared page (`exec_module` in CI, job
158517197372) was then killed with a page fault: a limited child made
just before had grown what is set aside past the room the report left
(`ROOM`, 4 MiB). Fix:
- `memory::OUT` counts the frames out with the device. It changes under
  the frames lock, in the same step as the blocks leave or come back,
  and when a report gives up on the device (those blocks never return).
- `memory::ROUNDS` counts the rounds of a report that ended, raised
  under the frames lock with a round's blocks given back or given up.
- The last try of a single frame or of room, after the images kept
  loaded were dropped and closing sockets gave way
  (`KernelFrames::alloc`, the last try of `KernelFrames::alloc_set_aside`,
  `KeptFrames::alloc`, `cell::cells_may_take`), goes through
  `memory::after_report`. It reads `OUT` and `ROUNDS` under the frames
  lock and tries again. While it is refused with frames out, it waits
  outside the lock for the next round to end and tries again. A report
  gives blocks back in rounds, and may take the next round's at once:
  a waiter that waited for every frame to be back could miss every zero
  and wait for the whole report. The wait is bounded by the report's own
  `WAIT_NS` (1 s) or 2^28 looks, then a last try. A 2 MiB request is
  refused at once: its caller falls back to 4 KiB pages.
- The wait ends: the reporting CPU holds no lock a waiter holds, and
  allocates nothing until the blocks are back. A CPU never waits for
  its own report.
- Cost: none where an allocation fits. The four checks in `memory` are
  as before, and only a refusal reaches the cold `after_report` (the
  `-icount` gate caught about 16 instructions per frame taken in a first
  version that read `OUT` in the checks).

**Placement (hardware boundary).**
- `rhizo-virtio`: the device, with its feature negotiation and its
  queue. It goes through `rhizo-hal` registers and memory, as the
  network and vsock devices do.
- `rhizo-mm`: the touched bitmap and the choice of blocks, plain data
  tested on the host.
- The kernel: wiring only, in `kernel/src/cell/frames.rs`, the file of
  that concern.
- `live.rs`, `host.rs` and `sched.rs` are not touched beyond one call
  at most.

**VMMs.** QEMU (`virtio-balloon-device,free-page-reporting=on` on
virtio-mmio, `virtio-balloon-pci` on `q35`), Cloud
Hypervisor (`--balloon size=0,free_page_reporting=on`) and Firecracker
(the balloon device with free page reporting, which version 1.14.0
added: the pinned 1.15.1 offers it). `xtask` adds the device. A kernel that finds no balloon device
reports nothing and behaves as today.

**Metric.**
- `density.returned_bytes` per VMM, with KVM: the VMM's proportional set
  size (PSS) read from `/proc/PID/smaps_rollup`, as `add-vm-comparison`
  D10 reads it, in two states:
  - with 1,000 idle forks live, each run into its sleep, after a report
    of every free block made before they were forked;
  - after they ended, `balloon::report` and the device's answer.
- The metric is the drop. Target: at least 90 % of the memory those
  forks touched.
- Why live, not "after they ended, before the report", as first
  written: the reports made as frames are freed and when the VM goes
  quiet run during the kills, and would hide part of what is given back.
  Why the report before the forks: what earlier benchmarks freed would
  otherwise go out in the same report and count, so the drop could pass
  what the forks took. `xtask` says so when it does.
- It runs last in the benchmarks' first pass: after its full report, a
  later benchmark would make the host back its memory again within its
  timings.
- Under QEMU TCG it is measured too, but not gated: emulation backs
  memory the same way, but the host is noisier.
- The cost of a report, `cell.report_insns` (icount), is gated so that
  reporting stays off the hot paths: nothing is reported while the
  threshold is not reached. The icount runs have no balloon device, so
  it counts the report's own work without it (decided by the
  coordinator): 8 large pages freed, then 8 blocks taken out of the
  allocator and given back (`balloon::report_work`). It leaves out the
  queue and the device's exit.

**As implemented in task 2.3.**
- Queues. The statistics queue is negotiated when offered, as Linux
  does, and the reporting queue follows it: index 3 on QEMU (which
  always has it) and Cloud Hypervisor, and 2 on Firecracker without
  statistics. Every queue before the reporting one is enabled, the
  statistics queue included, and none of them gets a buffer: Cloud
  Hypervisor refuses a balloon whose inflate and deflate queues are not
  enabled, and its version 54 hands the enabled queues out in order, so
  with the statistics queue disabled it took the reporting queue for
  it, never answered a report, and the reporting CPU waited forever.
  Each queue has 32 entries, the reporting queue's size on QEMU and
  Cloud Hypervisor, so a report holds at most 32 blocks.
- A report the device does not answer within a second is given up on:
  its blocks stay out of the allocator, as the device may still discard
  them, and nothing more is reported. No CPU waits on the device for
  longer.
- Placement. The device is found and driven in `kernel/src/balloon.rs`,
  as the network card is in `kernel/src/wire.rs`: mmio transports
  first, then PCI bus 0. The threshold is checked at the end of
  `sched::end`, one call, which every teardown and every suspend goes
  through. A park is not hooked: it runs under the scheduler's lock,
  and a report waits on the device.
- `balloon::report` replaces `Host::report_free`: a report needs nothing
  of the host.
- Room. A report takes blocks only while the allocator keeps 4 MiB free
  beyond what it keeps for the kernel and reserved domains, so the
  blocks it holds while the device reads them never make an allocation
  fail. A CPU that finds another one reporting skips its report.
- VMMs. `xtask` adds the device to the VMs that get a network card (the
  in-kernel tests and the cell benchmarks): QEMU's virtio-mmio
  `virtio-balloon-device` on `microvm` and `virt` (whichever transport
  the card uses), `virtio-balloon-pci` on `q35`, Cloud Hypervisor's
  `--balloon size=0,free_page_reporting=on`, and Firecracker's
  `balloon` with `free_page_reporting`.

## D9. The kernel's table of cells: 261,120 cells (task 3.0)

**Why.** `rhizo_cap::limits::CELLS_MAX` (65,536) was chosen before
parking. Design D19 of `add-cell-hierarchy` (archived) gives it as "the
cell table's capacity", against which D4 there admits reserved roots'
descendant budgets. Since #376 it really bounds every cell. Without
parking, 1 GiB holds 46,648 idle cells (`density.oom_cells`, x86_64
`qemu-microvm`); with parking the fill went past 131,071. A bound of
65,536 would make `density.oom_parked_cells` at most 1.4 times
`oom_cells`, against D7's target of 3 times. The bound must not be what
the benchmark measures.

**The bound.** It is 2^18 − 1,024 = 261,120. The control protocol's
longest reply that names every cell of a subtree (`resume --tree`) takes
4 bytes a cell in a frame of at most 1 MiB (`MAX_PAYLOAD`). At 261,120
cells that is 1,044,480 bytes, which leaves 4 KiB for the reply's own
fields. At 2^18 it would not fit. `fork` names at most 1,024 copies
(`MAX_FORK`), so its reply is never the limit.

**What grows with the number of cells.** Host times are from `--release`
probes on the development host: native code, so in-VM times are higher.
They are not kept in the repository; in-VM times at the bound are task
3.0's verification. "Hold" is how long one operation holds its lock or
its CPU. The rule is that nothing over 10 ms goes in. What is already
over today comes first, each item in a small PR of its own with a failing
test or a measured figure. 3.0, which raises the bound, comes after all of
them.

| # | What | At 65,536 (today) | At 261,120 | Done in |
|---|---|---|---|---|
| 1 | `Host::reparent_on` and the policy trial (kernel/src/cell/tree.rs) clone the whole tree, through an infallible `Vec::clone`, at a cell's request (`asks.rs`: reparent, promote). Up to twice the live cells in nodes of 64 bytes, as gone nodes count too. | 2.9 ms; up to 8 MiB, the kernel's whole reserve, so with memory full the kernel panics instead of refusing | 15.7 ms; 16 to 32 MiB | PR C1, security, first: check the move, then apply it, with no copy. Failing test: a move with no memory free is refused or done, never a panic, and the tree is unchanged when refused. |
| 2 | `Tree::end` of a cell with descendants: `nodes.retain` with `gone.contains`, nodes times gone. `kill_tree` ends leaves first, but a cell that exits or is killed alone does not. | 241 ms for a root with 65,000 below (19 ms with 16,384) | quadratic, seconds | PR C2: `gone` sorted and a binary search, or `bury`. Measured figure in the PR. |
| 3 | `subtree` (breadth first, one look per child), and through it `kill_tree`, `suspend_tree` and `reparent` | 11 ms for 65,000 cells, in one hold | 58 ms | PR C3: `kill_tree` and `suspend_tree` work a part at a time (one hold per part of at most a few thousand cells); `reparent` of a large subtree checks depth and policies once. `kill_tree` also looks each cell up in `suspended` linearly: kept sorted, or looked up once. |
| 4 | `least_urgent` walks every waiter and sleeper (a full walk) | 1.5 ms | 21 ms | 3.1's cursor (each walk goes on where the last stopped) moves into 3.0, which then lands before 3.1. |
| 5 | `reshare` (kernel/src/cell/shares.rs) walks every node and builds several vectors, through infallible allocations, on every cell that enters or leaves, once any node has a weight, a cap or a CPU set. Only the host sets those (a cell's child gets the defaults, or its parent's narrowed cap), so a cell cannot start it, but one capped root makes every spawn linear. | to be timed (PR C4) | to be timed | PR C4: reshare only the subtree that changed, with fallible allocations, or keep the bound lower if it stays over 10 ms. |
| 6 | `Tree.nodes` grows by doubling. With 12 MB free it could not take 16 MiB more, which is what stopped the fill at 131,071. Growing by an eighth above 2^16 nodes still takes the new buffer while the old is held: 9/8 of the vector at once (18 MiB at the top of the bound), not an eighth of it. The copy is about 2.7 ms on the host; each node is copied about 8 times over its growths. | — | 18 MiB at once | 3.0. A growth refused near the end of the fill is reported by the benchmark as "cell table storage", not "memory full", with the free memory at that moment (D7, task 3.1). |
| 7 | `Tree::reserved_roots`, on every `refresh_reserved` (each copy of a reserved root, `place`, limits) | 0.36 ms | 2.1 ms; quadratic over a fill of reserved copies | 3.0: a running sum, like `unreserved`. |
| 8 | Sleep list (`VecDeque`, filed in order) and its hints (2 slots a sleeper, rebuilt as they double) | — | 35 µs to file at the front; hints of 4 MiB | Unchanged. |
| 9 | `Refs.extra` (frames.rs) | `u16` panics past 65,535 holders of one frame | — | `u32`, in 3.1. |
| 10 | Other counters: `Node.children` (`u16`, bounded by `CHILDREN_MAX`), `Domain.members`, numbers, identifiers (`u32`), address-space tags (`u16`, reused) | — | — | Unchanged. |
| 11 | Host lists `templates`, `suspended`, `held_aside`, searched linearly | as many as templates and suspended cells | — | Item 3 covers `kill_tree`'s lookups. |
| 12 | Snapshot bundles: a 32-bit count checked against `CELLS_MAX` | — | — | Format unchanged. An older kernel refuses a bundle of more than 65,536 cells. |
| 13 | `list`, `grants` and `approvals` replies: one frame of 1 MiB, and each `list` row walks the table twice | `list` fits 15,000 to 20,000 cells (1,363 with long labels and 64 rules); its time grows with the square of the cells | — | A known limit, refused cleanly since #371. Its owner is the host and control lane, whose parts in #372 lift it. The fill runs inside the kernel and uses no `list`. |
| 14 | The module list | stops fitting before 2^18 | — | A known limit, same owner. |

**Not changed.** Snapshot format, control protocol, `bench/baseline.json`.
3.0 changes `CELLS_MAX`, the growth of `Tree.nodes`, the running sum of
reserved roots and the cursor of `least_urgent`; items 1 to 3 and 5 go
first, each in its own PR. `density.oom_parked_cells` reports whether its
fill ended on memory or on this bound (D7, task 3.1); a fill that ends
on the bound has missed the target.

## D10. A bounded exposure check (D9's follow-up of item 2)

**Why.** The exposure check (requirement "Exposure ceilings" of
`cell-hierarchy`) runs on every grant, transfer, accepted channel, child,
move, promotion and narrowing once any handle exists. After #387 it walks
in time proportional to what it reaches. That is still too much: one
check of one cell holds the tree lock, so every domain waits for it.
Measured on the host (release, `rhizo-cap` alone; in the VM it is
slower):

| One check | 1,000 cells | 10,000 | 65,281 | 261,120 |
|---|---|---|---|---|
| (1) Any domain with one handle: move or narrowing of a connected cell (the first, undirected walk) | 1.7 ms | ~17 ms | 90 to 124 ms | ~0.45 s if handles join domains |
| (A) A ring of channels among N children with ceiling `none` under a parent with `full`: any grant, channel end, child or narrowing in it | 1.5 to 1.8 s | ~150 s | ~1.7 h | ~28 h |
| (B) A distinct egress list per cell, one handle anywhere in the domain | 12.6 ms | ~0.4 s | 42 s | ~11 min |

Figures marked "~" are extrapolated from the measured growth: N^2.2 for
(A) from 100 to 1,000 cells, N^2 for (B) from 1,000 to 65,000.

Any cell with a descendant budget can build (A) or (B). (B) even looks
harmless. Many holders of one endpoint (holders of an object are not
bounded) make one more case: each visit enumerates all of them.

There are three causes:
- the undirected first walk covers the whole domain;
- every cell whose ceiling does not hold every policy of its component
  walks on its own;
- the policies are deduplicated by comparing each with every other.

The target is no check over 10 ms in the VM, whatever a cell builds.
The decisions below are the coordinator's.

**Notation.** A walker `w` reaches the cells of the directed walk from `w`
that never enters an ancestor of `w`, along today's edges (`Flows::next`).
The check holds when, for every walker `w` and every cell `r` it reaches,
`egress(r)` is within `ceiling(w)`. A *handle end* is a cell that holds a
grant, or is the object of a grant on a cell. `S(x)` is the subtree of
`x`, `x` included. The tree keeps two invariants: `egress(c)` is within
`egress(parent(c))`, and `egress(c)` is within `ceiling(c)`.

### P1. Walk only where handles are (needed)

**Lemma 1.** A cell `w` with no handle end in `S(w)` passes on its own.

Its only edges are to its parent, an ancestor the walk does not enter,
and to its children. Their edges are the same, so it reaches only
`S(w)`. Every `r` in `S(w)` has `egress(r)` within `egress(w)` (first
invariant, by induction), which is within `ceiling(w)` (second
invariant).

**Lemma 2.** A walk that reaches `p` need not enter a child `c` of `p` with
no handle end in `S(c)`.

Inside `S(c)` the only edges are tree edges, so the only way out is
through `p`, already reached. Every cell of `S(c)` has an egress within
`egress(c)`, which is within `egress(p)`. `egress(p)` is checked when `p`
is reached, and `within` is transitive (rule containment; `none` and
`full` are its ends). So entering `S(c)` can neither fail the check nor
reach anything new.

The same holds for the undirected first walk. A skipped cell's policy is
within its parent's, so the parent's stands for it in the set of
policies that decides who needs a walk of its own.

**Counter.** Each cell has `ends(x)`: the grants held by a cell of `S(x)`
plus the grants on a cell of `S(x)`. It is kept by `Grants`, beside its
indices, in a vector sorted by cell, holding only cells with a non-zero
count. It is updated along the ancestors (at most `DEPTH_MAX`) on grant,
transfer, revocation and end. A move or promotion moves `ends(top)` from
the old ancestors to the new ones. The `Change` of C1 carries the old
parent for this.

It is derived state, rebuilt from the grants and the tree on restore,
never put into a snapshot. Its room is reserved with the grant's own, so
updating it cannot fail. Walks then enter a child only if `ends` is
non-zero there.

The cost of one check becomes O(handle ends in the component × depth),
whatever the domain's size. A domain of 65,281 cells with a few handles:
microseconds.

**Oracle.** Today's check stays in the tests (`exposed_by_walk`, with
`reach_sorted`). A property test runs random trees, grants, transfers,
revocations, ends, moves, promotions and narrowings. After each step it
compares the bounded check with the oracle on every cell, and the kept
`ends` with a count made afresh.

### P3. One walk per group of walkers (needed)

**Lemma 3.** Group the walkers that need a walk by `(parent, ceiling)`.
One walk from all of a group, entering none of their common ancestors,
reaches exactly the union of what each reaches. The group passes if and
only if each of its walkers passes.

Siblings have the same ancestors, so each walk excludes the same cells,
and a walk from several sources with one excluded set reaches the union
of the single walks. All of the group share one ceiling. So a cell of the
union outside that ceiling is reached by some member, which fails on its
own, and the converse is immediate.

So the check is exact with one walk per group, and needs no fallback.
The number of groups is the number of distinct `(parent, ceiling)` pairs
among the walkers, and an adversary can make that grow. P2 bounds it.

### P4. Policies sorted by content (needed)

The set of policies of a component is collected, sorted by content (an
order on `Egress`: kind, then its rules, which are kept sorted) and
deduplicated, in O(n log n) comparisons. Two equal lists may sit in
different `Arc`s. A group's ceiling is compared with the set's maximal
elements only. Every comparison counts as work under P2.

### P2. A bound on the work of one check (needed)

**Work.** It counts every lookup of a node, step to a sibling, grant
record looked at (held or on, each holder of an endpoint included), mark
set and comparison of policies or rules.

A check whose work passes `CHECK_WORK_MAX` stops and is refused with
`Error::TooComplex`, changing nothing:
- `EMLINK` to a cell;
- the control protocol's `Failed` to the host, with the text
  `exposure check too complex: <units> past <bound>`;
- audited as a `Tree` denial with that text, which fits the detail of
  today's records (no new format, no new protocol version).

`CHECK_WORK_MAX` is set from the cost of a unit, so that a full hold
takes at most 10 ms on the slower architecture: 100,000 units (point 6
and "As built").

**What takes authority away is never refused for complexity:**
- **Revoke, kill and end** run no check today and run none after. They
  only remove edges, so no exposure can grow.
- **Lowering an egress with the ceiling unchanged** runs no check. Proof:
  edges are unchanged, and ceilings are unchanged; the descendants'
  ceilings are intersected with the top's, which is the same. Egresses
  only shrink. So every `egress(r)` within `ceiling(w)` that held still
  holds. Today this path checks; after this change it does not. A parent
  can always cut a child's network, however tangled the child made its
  component.
- **Narrowing a ceiling** does need a check: the cell's own condition
  tightens. Past the bound it is refused, the closed side: the ceiling
  stays as it was, and so do the handles, which were admitted against
  that ceiling. The parent can still lower the egress (no check), revoke,
  or kill.
- **A promotion at a parent's end** needs a check. Past the bound the
  cell ends instead, as it does today when the check refuses.

**Who pays.** A check walks one component: cells joined by tree edges
and handles. A cell can make its component expensive, and then its
siblings', parent's and ancestors' operations that touch that component
are refused. The parent's way out is never refused: it kills the child,
revokes its handles or lowers its egress.

No cell can do this to another domain on its own:
- tree edges stay within a domain;
- handles reach another domain only through a grant the host made (a
  cell grants only what it holds or derives, and opens a channel only
  with the message right on the target, a handle);
- P1 skips every subtree without handle ends, so another domain enters
  a walk only through a handle the host gave.

**The lock while a cell loops.** The tree lock is a spinlock taken by
compare-and-swap, so it is not fair. A cell can repeat the most
expensive admitted check on its kernel endpoint in a loop, on one CPU.
The PR measures, in the VM with 4 CPUs, how long a cell of another
domain waits for the lock: median and worst over 10 s.

If another CPU can be shut out, the remedy is to charge each domain the
work of its checks against a refill by time (passed in, as the core
needs). Past it, a check waits for the next refill before taking the
lock, with `EAGAIN` to a cell that asked without blocking. This keeps
any domain to a set share of the lock's time. The figure comes before
the remedy.

### Honest shapes against the bound

Estimates from counting units, for N cells with ceiling `none` under a
parent with network, each with one channel. The PR measures each at
1,000 cells in a test that must pass.

| Shape | Units, about (first estimate) |
|---|---|
| Hub is the workers' parent | 8N: workers reach only themselves, since the hub is their ancestor |
| Hub is the workers' sibling | 11N: one group, which reaches all through the hub |
| Pipeline: each worker to the next | 10N |
| N agents holding one accelerator, or N readers of one view with one writer | 6N, each object expanded once per walk (point 1) |
| Tree of managers, depth d, each worker's channel to its manager | (5 + 5d)N: each cell is walked once per manager above it |

The units measured, and the change that took the tree of managers off
its (5 + 5d)N, are under "As built".

### Decided after review (the coordinator's six points)

**1. An object's holders are expanded once per walk (needed).** Today each
holder reached enumerates every holder of its object: N² for N agents on
one accelerator or N readers of one view. A walk marks each expansion in a
sorted set of `(object, side)` it carries:
- an endpoint's or an accelerator's holders are joined, so expanded once;
- the peer endpoint's holders once, from the first holder that may send
  (any, undirected);
- a view's readers once, from the first writer (all holders once,
  undirected).

Each expansion counts its holders as work. The table below gets both
shapes.

**2. `ends` sees what is about to change.** `ends` counts the grants as
they are, but a check runs before its grant is made (the records in
`extra`) and, since C1, against the tree after a move (`After`). Entering
a subtree is never wrong, since Lemma 2 only allows skipping. So a
subtree is skipped only when sure:
- a cell is taken to have ends if `ends` says so, or if it is an
  ancestor or self of a cell named in `extra` (holder, or object cell).
  A moved top's new ancestors need nothing more (see "As built": a move
  needs no pending chain);
- the old ancestors keep their count, which only enters more.

The walkers of Lemma 1 are chosen by the same rule. The property test
covers it: with the rule removed, it fails, a grant whose new record is
the only end in its subtree being admitted where the oracle refuses.

**3. The bound is per hold of the lock.** `Grants` keeps the work left in
the current hold. The kernel refills it each time it takes the lock under
which grants are checked (`with_handles`, and `handles_admit` and
`handles_admit_change`), and nowhere else.

These operations run more than one check in one hold, and so share one
budget:
- a fork into many copies (`inherit`, one check over all of them);
- copying a bundle's or a fork's channels (`copy_endpoints`, one per
  channel);
- a message carrying up to 16 handles (`transfer` and `rehome`, one per
  handle).

The PR lists any other found while coding. **Promotions at an end** are
checked after everything that ends has gone (as today, `ended.promoted`
after `Tree::end`), all in one hold, each subtree's walkers in the same
groups (P3), so walks are shared.

When the budget runs out, the promoted subtrees not yet admitted end, in
the order of `ended.promoted`. **An honest child may then end because a
hostile sibling used the budget.** The spec says so. Its parent chose to
end with both children promoting.

**4. Two domains joined by a grant of the host's.** A tangled side makes
the other side's checks fail in every part of its domain that has
handles, since the host joined their components. The way out is on that
side: it drops (`close`) or revokes the handle that joins them, and
neither runs a check. The text for `docs/security.md` says it.

**5. Cost of `ends`.** Up to 16 insertions into a sorted vector per grant
and per revocation. The PR gives the time of one grant and one revocation
with 261,120 cells that all have a count, against today.

A field in the tree's node is not free: `Node` is 64 bytes, a cache line,
with no byte to spare. A side vector beside `nodes` would have to follow
every insertion, burial and tidy of the nodes. So the count stays in
`Grants`, and the tree's changes reach it through the kernel:
- **A move or promotion** passes the old parent in its `Change`, and
  `Grants::moved` subtracts `ends(top)` along the old ancestors and adds
  it along the new ones.
- **An end** subtracts `ends` of the ended cell along its surviving
  ancestors and drops the entries of the cells that went. Records of a
  gone cell later removed update only the side still in the tree.
- **A rekey** moves the entry.

`Grants::check` compares the kept counts with fresh ones, so the
in-kernel tests that call it see a missed path.

**6. The bound and the lock.**
- `CHECK_WORK_MAX` is set so that a full hold takes at most 10 ms on the
  slower architecture, from the measured cost of a unit. If the tree of
  managers six deep stays under 1,000 cells, the walk carries each node's
  place instead of looking it up (the part of P5 that does that). If it
  is still under 1,000 after that, the figure goes to the coordinator,
  and the bound is not raised past 10 ms.
- The lock: the median and worst wait of a cell of another domain on
  4 CPUs, while a cell repeats the most expensive admitted check, is
  measured with the code and shown before any remedy.

### As built (measured)

**Every step is charged.** Each step of the check is charged before it
is taken, or as it is taken:
- each record looked at, whether followed or not, charged once per run
  (the length of the holder's list or of the object's slice, before it
  is walked);
- each visit and each child looked at;
- each comparison of a sort, at its worst `n (1 + log2 n)` times the
  cost of one comparison, charged before it runs;
- each `within`, at `1 + |a| |b|` rules.

Policies are taken apart by address first (a linear pass while there
are at most 8, then a sort), and then by content. A test build counts
the steps actually taken (`exposure::steps`). The honest shapes and the
property test hold the count to at most three steps per unit charged:
the shifts of a walk's few sorted cells are the third. A walk's
ancestors are marked as visited when it starts, so they cost no lookup
per visit.

**The bound is 100,000 units** (decided by the coordinator). Each shape
passes at 1,000 cells in `honest_shapes_of_a_thousand_cells`, at most:

| Shape at 1,000 cells | Units |
|---|---|
| Hub is the workers' parent | 30,031 |
| Hub is the workers' sibling | 30,040 |
| Pipeline | 29,024 |
| One accelerator | 19,033 |
| One view, one writer | 19,033 |
| Managers, 3 deep | 41,468 |
| Managers, 6 deep | 45,301 |

With every step charged, managers six deep had passed the bound at
about 1,565 grants: 128,000 units at 1,000 cells. A user building that
org chart would have had a new channel between a manager and a worker
refused (`EMLINK`, or "exposure check too complex" to the host). The
change that brought it down:
- **A group whose offenders are all above it does not walk.** For each
  ceiling, the check keeps the connected cells whose egress that ceiling
  does not hold, while there are at most 8.
- A walk never enters its walkers' ancestors, and reaches only connected
  cells. So a group all of whose offenders are its parent or above it
  has nothing to find.
- In a tree of managers under a root that sends anywhere, the root is
  the only offender, so no group walks.
- If there are more than 8 offenders, every group of that ceiling walks,
  as before.
- The property test compares the result with the oracle.

A unit costs 33 to 77 ns on the host (release, loaded machine).
`cell.exposure_check_us` and `_insns` measure managers six deep in the
VM.

**The fast path: a tree without policies.**
- **The counts.** The tree counts its cells whose egress is not `None`
  and those whose ceiling is not `Full`.
- **The rule.** With none of either, the check returns at once. If no
  cell sends anywhere, every reached egress is `None`, which every
  ceiling holds. If every ceiling is `Full`, every egress is within it.
- **Why the rule holds for everything that can carry exposure.** The
  check only compares `egress(r)` with `ceiling(w)` along its edges.
  Each kind of handle or source is one of those edges, or nothing:
  - accelerator handles, a hosted model's included: an edge between
    their holders;
  - views and volumes shared with others: an edge from writers to
    readers;
  - module children: cells of the tree, with their own egress, counted;
  - the host's grants: edges, between cells only;
  - a deny floor: on the card, below every egress, so it only narrows.

  None of these is an egress of its own outside the tree's counts. So
  with either count at zero, no edge can lead to a failed comparison.
- **Where the counts are kept.** They change wherever a policy is set:
  - a root or a child added;
  - a fork's copies;
  - a change (policy, move, narrowing), from the subtree's new policies;
  - an end, of the cell or of its cascade.

  Restores build the tree through the same paths.
- **Checks of a planned change.** These read the counts as the change
  would leave them (`After::policed`, a step per cell of the subtree,
  charged). So the move that sets the first egress or the first
  ceiling is checked in full.
- **Tests.** `Tree::check` recounts. The property tests compare every
  check with the oracle, which has no fast path, over random trees,
  policies and handles.
- **Benchmarks.** `cell.handle_pass` (default policies) takes the fast
  path. `cell.handle_pass_policed` measures the same pass in a tree
  with policies, where the check walks. The honest and hostile shapes
  all set policies, so they walk.

**`ends` without per-grant cost on a revocation.**
- A batched revocation (a handle passed on `BATCH` times or more) takes
  its grants out of the counts as `unindex_freed` compacts `by_holder`
  and `by_object`. Both indices are grouped by cell, so there is one
  walk of `ends` per cell, not one per grant.
- A count that reaches 0 stays in the list until zeros are half of it,
  and then all go in one pass. So ending a subtree is linear.
  `Grants::check` compares only the counts that are not 0.
- On the host, a revocation of 101 grants costs 12.3k instructions, where
  main costs 10.8k and the first build of this change cost 17.2k.

**A move needs no pending chain.** What a new ancestor of a moved
subtree reaches through it, a cell of the subtree with a handle end
reaches too. That cell's ceiling is within the ancestor's, because
ceilings are clamped to the parent's on every add, move and policy
change (`ceilings_stay_within_the_parents` holds this). So only the
records of `extra` mark cells as pending. With that rule removed, the
property test fails.

**A cell without ends is not walked.** It is checked on its own: its
egress must be within its ceiling, since its subtree's egress is within
its own. This covers a non-leaf whose egress is wider than its ceiling,
which the D9 shortcut caught only for leaves.

**Holds.**
- A check outside a hold has the whole bound.
- The kernel opens one hold for the promotions at a parent's end, and
  checks them in the order of `ended.promoted`: the cells that fit under
  their new parent first, as `Tree::end` leaves them, each child of a
  cell that ended in the order of its parent's children, the parents in
  the order they ended (the cell itself, then its descendants breadth
  first). The first take the work. A promoted root with no handle end
  in its subtree passes on its own (lemma 1): it costs nothing and is
  never refused, however many there are
  (`promotions_past_a_parents_children_are_checked_for_free`).
- Those refused go in `Ended::refused`, which `Tree::end` reserves as
  long as `promoted` before the tree changes. A cascade can promote more
  cells than a cell can have children (two children with 513 to keep
  each: 1,026), and toward the host there is no bound, so no fixed array
  holds them (`more_promoted_than_a_parents_children`).
- Each check of `copy_endpoints`, one per channel, still has its own
  bound, so a fork's copies are bounded per channel, not per fork.

### Not changed

Snapshot format, control protocol version, audit record format. In
`bench/baseline.json`, only `cell.exposure_check` and
`cell.handle_pass_policed` are added.
