# Park idle cells: drop their page tables while they wait

## Why

Density is wave W5: how many mostly idle agents one node holds. Today
an idle cell forked from a template costs about 22 KiB, and a 1 GiB VM
holds about 46,000 of them before the kernel refuses one
(`density.oom_cells`, 46,201 on `qemu-microvm`). That is about 2.6 GB
per 100,000 idle agents, more than the agents' own state.

We measured where those 22 KiB go (design D1). Page tables take
**16 KiB of them (73 %)**: the root table of the fork, and the three
tables copied on the path to the one page the cell writes after the
fork. The page itself takes 4 KiB and the cell's record 2 KiB. Nothing
else grows per idle cell: its files, sockets, handles and scheduler
entries are shared with its template or amortized.

An idle cell does not need its page tables while it waits: no CPU runs
it. A suspended cell (a snapshot) already costs 5.3 KiB, a quarter as
much, but only the host can suspend and resume it, and a suspended cell
is out of the scheduler: its timers and sockets do not wake it.

## What Changes

- **Parking.** The kernel may park a cell whose threads are all asleep
  or waiting on descriptors. A parked cell keeps its identity, place in
  the tree, files, sockets, handles, record and waits. Its page tables
  are freed, and its pages are kept in a compact list of the frames it
  maps (no page copied).
- **Waking.** A parked cell is woken by its deadline, its sockets or the
  host, exactly as a live waiting cell is. It is then unparked: its
  tables are rebuilt lazily from the list, the template's tables shared
  again where it is a template copy. A parked cell behaves exactly like
  the same cell left live.
- **Policy.** The host parks on request (`Host::park`). The kernel parks
  waiting cells by itself (furthest deadline first) only when free memory falls below
  a watermark, before it would refuse memory. No cost while memory is
  plentiful, and no clock read in core logic.
- **Free frames back to the host (design D8, task 2.3).** The kernel
  reports free 2 MiB blocks it has touched to the VMM through a
  virtio-balloon device with page reporting only, so parked, suspended
  and ended cells stop costing host memory. The report runs when enough
  frames have been freed, never on a timer. A VM without the device
  behaves as today.
- **Metrics.**
  - `cell.parked_bytes`: memory per parked idle cell. Target: at most
    7 KiB on both architectures, from 22 KiB.
  - `cell.unpark_us`: from a parked cell's wake to its first instruction.
    Target: at most 5 µs on `qemu-microvm`.
  - `density.oom_parked_cells`: idle cells held in 1 GiB with parking.
    Target: at least 3x `density.oom_cells`.
  - `density.returned_bytes`: the drop in the VMM's PSS once 1,000
    ended forks' frames are reported. Target: at least 90 % of what they
    touched, with KVM.
  - `cell.report_insns`: the cost of one report (icount).

## Impact

- Specs: `snapshots` (parking, waking, memory returned while parked),
  `physical-memory` (free blocks reported to the host), `benchmarks`
  (five metrics).
- Code (later, by tasks): `rhizo-mm` (a page list taken from and
  rebuilt into a page table, host-tested), `rhizo-cell`, and the
  kernel's cell host. The host part touches the hotspots `Live`, `Host`
  and the scheduler's waiting set (design D6).
- Free page reporting (D8): `rhizo-mm` (the touched bitmap),
  `rhizo-virtio` (the balloon device), `kernel/src/cell/frames.rs`, and
  `xtask` (the device on each VMM).
- No snapshot format change and no control protocol change in this
  step.
- Not in this step (design D5, later changes):
  - compressing parked pages;
  - shrinking the cell record to a smaller heap class;
  - metering copy-on-write copies.
