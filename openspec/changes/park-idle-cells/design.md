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
  fault on memory does. A parked cell that ends with its host gives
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
  a fault, as in task 2.1: with memory exhausted, a cell woken from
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
  - after 1,000 idle forks have run and ended, before the report;
  - after `balloon::report` and the device's answer.
- The metric is the drop. Target: at least 90 % of the memory those
  forks touched.
- Under QEMU TCG it is measured too, but not gated: emulation backs
  memory the same way, but the host is noisier.
- The cost of a report, `cell.report_insns` (icount), is gated so that
  reporting stays off the hot paths: nothing is reported while the
  threshold is not reached.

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
probes at 2^18 cells on the development host. They are not kept in the
repository, and in-VM times are to be measured in task 3.0. "Hold" is
how long the operation holds its lock or CPU at the bound. Every item
must stay under 10 ms; otherwise it is cut into parts or the bound stays
lower.

| What | Where | At 2^18 | Hold, and what is done |
|---|---|---|---|
| Tree nodes: 64 bytes each, sorted by identifier, gone nodes up to as many again | `rhizo-cap` `Tree.nodes` | 16 MiB to 32 MiB | Growing by doubling needs 16 MiB more at once: with 12 MB free, the fill stopped at 131,071. Above 2^16 nodes it grows by an eighth (copies 16 MiB, about 2.7 ms on the host with the copy at doubling). Adding a cell stays amortised: each node is copied 8 times over its growths. |
| Adding a cell, ending one | `add_root`, `add_copies`, `end` | 12 µs (at the end), 88 µs (a gone node in the middle) | Unchanged: fresh identifiers go at the end, and ends leave gone nodes. |
| Sum of the reserved roots | `Tree::reserved_roots`, on every `refresh_reserved` (each copy of a reserved root, `place`, limits) | 1.7 ms, a walk of every node | Kept as a running sum, like `unreserved`: otherwise filling with copies of a reserved root is quadratic. |
| Sleep list | `rhizo-sched` `sleeping` (`VecDeque`) and its hints | 35 µs to file at the front; hints of 2^19 slots (4 MiB) rebuilt as they double | Unchanged. |
| Least urgent walk | `rhizo-sched` `least_urgent`, under pressure | 16 ms for 2^19 waiters and sleepers in one walk | 3.1's cursor already cuts it: each walk goes on where the last stopped and ends when memory is back. |
| Frame reference counts | `kernel/src/cell/frames.rs` `Refs.extra` | `u16` panics past 65,535 holders of one frame | `u32`, in task 3.1 (forks of one template share its frames). |
| Other counters | `Node.children` (`u16`, bounded by `CHILDREN_MAX`), `Domain.members`, numbers and identifiers (`u32`), address-space tags (`u16`, reused, not one per cell) | — | Unchanged. |
| Host lists | `templates`, `suspended`, `held_aside` (searched linearly) | as many as templates and suspended cells | Unchanged: suspended cells are listed one by one by the operator. |
| Snapshot bundles | `rhizo-snapshot` `bundle.rs`: a 32-bit count, checked against `CELLS_MAX` | — | Format unchanged. A bundle of more than 65,536 cells is refused by an older kernel. |
| `list`, `grants`, `approvals` replies | control protocol, one frame of 1 MiB; each `list` row walks the table twice | `list` fits 15,000 to 20,000 cells (1,363 with long labels and 64 rules); its time grows with the square of the cells | A known limit, refused cleanly since #371. Its owner is the host and control lane: the parts of #372 lift it. It holds up neither this nor 3.1: the fill runs inside the kernel and uses no `list`. |
| Module list | control protocol | stops fitting before 2^18 cells | A known limit, same owner. |

**Not changed.** Snapshot format, control protocol, `bench/baseline.json`.
Only `CELLS_MAX`, the growth of `Tree.nodes` and the running sum of
reserved roots change. `density.oom_parked_cells` reports whether its
fill ended on memory or on this bound (D7, task 3.1); a fill that ends
on the bound has missed the target.
