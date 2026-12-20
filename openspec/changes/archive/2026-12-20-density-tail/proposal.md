# Proposal

## Why

Under `--accel icount` (QEMU `-icount shift=0,sleep=off`, one
nanosecond per instruction) the server load at 4,000 cells on x86_64
`qemu-microvm` reports `density.sched_p99_us` of 45 to 53 and
`density.wake_p99_us` of 94 to 110, about twice what it reported before
#181 (`e402e34`: 24 to 29 and 39 to 43). #185 fixed the workers'
schedule and #189 showed the rest is not `Net::grant_gone`. And on
AArch64 `qemu-virt` the same load never finished under `-icount`, not
even with 10 cells for 1 second, while it does on x86_64 and on AArch64
without `-icount`.

Measured here (design D0, D1, D2):

- **AArch64 never finished because of QEMU, not of the load.** The
  first time the kernel waits for its virtual timer with `wfi`, QEMU
  8.2 (the one in Ubuntu 24.04 and on the CI runners) warps its clock to
  the end of time and then fires that timer forever, holding its big
  lock: the guest never runs again and QEMU ignores even `SIGTERM`
  (design D2). x86_64's LAPIC timer does not take that path.
- **The tail is mostly the kernel heap's trims.** At the end of the
  load, as the workers exit, the heap gives back its free pages three
  times (when its live allocations halve, change `add-heap-trim`). Each
  trim sorted 22,000 to 28,000 free blocks with a merge sort of the
  linked list, 7.7 to 9.7 ms with the heap's lock held, inside the end
  of a cell: every cell due meanwhile waited for it. That put the p99.9
  at 1.4 to 2 ms and 7 ms, and the maximum at 9.4 ms; with trims kept
  out of the load both p99s fall by a third to a half (design D0).
- **What is left is the workload.** Since #181 each `ping` operation is
  three runs of two cells through the run queue instead of a thread
  switch inside one cell, and the two wake-ups it makes always find the
  CPU busy (design D3).

## What Changes

- `rhizo_mm::heap`'s trim sorts each free list with a radix sort of
  its own links, 8 address bits a pass, as many passes as the list's
  span of addresses needs (3 within 256 MiB), with 4 KiB of stack and
  no other memory: 22,000 blocks in 1.4 ms instead of 7.7 ms under
  `-icount` (design D1). The trim's result and when it runs do not
  change.
- On AArch64, each CPU arms its physical timer, masked, 2^32 seconds
  ahead when it sets up its interrupts: it never fires, and QEMU's
  virtual timer is never the only one QEMU keeps, so the clock never
  warps to the end of time (design D2).
- A new host property test sorts free lists whose addresses need three
  passes.

### Out of scope

- `bench/baseline.json` (held by another pull request): the latencies
  improve; the baselines stay.
- Running cells woken by a socket change ahead of the run queue (a
  hand-off from the sender), which would shorten the wake-ups of the
  `ping` and `echo` workers: a scheduling policy, for its own change
  (design D3).

## Capabilities

### Modified Capabilities

- `benchmarks`: the server workload finishes under instruction counting
  on both architectures.

## Impact

`crates/rhizo-mm/src/heap.rs` (the sort and a property test),
`kernel/src/arch/aarch64/irq.rs` (the physical timer at each CPU's
setup). No hot path changes: allocating and freeing a block do the same
work, and the physical timer is written once per CPU at boot.
