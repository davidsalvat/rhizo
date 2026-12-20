# Design

Every figure here is under `--accel icount` (QEMU 8.2.2,
`-icount shift=0,sleep=off`: one nanosecond per instruction, so a run
measures retired instructions, whatever the host does meanwhile), with
the server load at 4,000 cells for 3 s, 1 vCPU, 1 GiB. "Main" is
`f20ebe2`; "pre-#181" is `e402e34`. Ranges are over three boots.

## D0. Where the tail came from

Temporary counters (removed) split the latencies by what made the cell
runnable and timed what ran between two of the boot CPU's takes:

| On main, x86_64 | p50 | p90 | p99 | p99.9 | max |
|---|---|---|---|---|---|
| Wake-up after a socket change (24,200) | 2.6 µs | 7 µs | 43 µs | 1.5 ms | 9.5 ms |
| Wake-up after a deadline (50,100) | 0.3 µs | 20 µs | 119 µs | 7.3 ms | 9.3 ms |
| Deadline passed to joining a run queue | 0.3 µs | 15 µs | 94 µs | 7.3 ms | 9.4 ms |
| Between two takes | 18 µs | 74 µs | 221 µs | 393 µs | 9.6 ms |

Deadlines went unnoticed for up to 9.4 ms because, three times per run,
no take came for 7.7 to 9.6 ms. Each time a cell had just ended
(`give_back` with `Back::End`): its slice took 3 µs, putting it back
7.7 to 9.4 ms. That time was `heap::trim_if_due` at the end of
`sched::end`: at the end of the load, as the workers exit, the heap's
live allocations halve three times (20,500, 10,200, 5,100), and each
halving trims (change `add-heap-trim`, its design D2):

| Trim | Free blocks | Pages given back | Merge sort (before) | Radix sort (D1) |
|---|---|---|---|---|
| 1 | 22,000 | 857 of 2,930 | 7.7 ms | 1.4 ms |
| 2 | 28,200 | 939 of 2,074 | 9.6 ms | 1.8 ms |
| 3 | 28,400 | 814 of 1,136 | 9.7 ms | 1.5 ms |

About 350 instructions per free block: a bottom-up merge sort of a
linked list walks the list twice per pass, and 22,000 blocks take 15
passes. Freeing the pages themselves is a bit each in the frame
allocator. The heap's lock is held throughout, and the run loop waits:
every cell due meanwhile waited for it, about 280 samples per run, all
in the top 0.4 %.

With trims kept out of the load (a trial, not shipped), the p99s fell
from 45–53 to 30–37 µs (scheduling) and from 94–110 to 51–57 µs
(wake-up), the p99.9s from 1.4–2 ms and 7 ms to 70–82 µs and 131–139
µs.

## D1. Sort the free lists by radix

| Option | Trim of 22,000 blocks | Memory | Hot path |
|---|---|---|---|
| Merge sort of the list (before) | 7.7 ms | none | unchanged |
| **Radix sort of the list, 8 bits a pass (chosen)** | 1.4 ms | 4 KiB of stack | unchanged |
| Per-page counts (a slab allocator; `add-heap-trim` D1) | none: a page goes back when it empties | a table of counts | a count and two links on every allocation and free, which `add-heap-trim` D2 measured at 0.2 to 0.7 % on `-icount` cell metrics |
| Trim only when idle | the same pause, at another time | none | unchanged; a busy CPU never trims, and a wake-up due during the pause still waits |
| Trim one class per call | the largest class alone takes most of it | none | unchanged |

The sort is a least-significant-digit radix sort on the list's own
links: a first walk finds the lowest and highest address; each pass
walks the list once, appending each block to one of 256 buckets by 8
bits of its offset from the lowest address (above the 16-byte
alignment every block has), then joins the buckets in order. Each pass
keeps the order of the one before (a block is appended after those
before it), so after the passes the list is in address order, as the
merge sort left it: the trim's walk and the order later allocations
follow do not change. The passes are as many as the span of the list's
addresses, in 16-byte units, has bytes: 3 within 256 MiB (the server
load's class pages span less), 4 within 64 GiB. Each pass costs about
15 instructions a block, against two walks per pass for each of the
merge sort's log2(n) passes. The buckets' heads and tails take 4 KiB of
stack; kernel stacks are 64 KiB on every CPU, and the trim runs from a
cell's end, not from an interrupt.

A new property test (`sort_orders_a_sparse_free_list`) sorts lists
whose addresses need three passes; it fails if the passes are capped at
two. The existing tests (the sort of 300 adjacent blocks, every trim
test) pass unchanged.

## D2. AArch64 under `-icount`: QEMU warped to the end of time

With `-icount sleep=off`, QEMU never lets a CPU sleep: when every CPU
idles, it advances its virtual clock straight to the next virtual timer
(`icount_start_warp_timer` in `accel/tcg/icount-common.c`). In QEMU
before 10.0, `timerlist_rearm` (`util/qemu-timer.c`) also calls it
whenever a timer becomes the first of the virtual clock's list. And
when the generic timer fires, `gt_recalc_timer` (`target/arm/helper.c`)
re-arms it for the next change of its status, which for a fired timer
is "never": `INT64_MAX`, and only then raises the interrupt.

So the first time the kernel waited for its virtual timer with `wfi`
(`irq::wait_ns`, from `sched::idle_until`), with no other virtual timer
in QEMU:

1. Every CPU idles: QEMU warps to the timer's deadline; it fires.
2. `gt_recalc_timer` moves it to `INT64_MAX`. It is the first and only
   timer, so `timerlist_rearm` warps again; the CPU is still idle (the
   interrupt is not raised yet): the clock jumps to `INT64_MAX`.
3. The timer is due again at once; it fires, is moved to `INT64_MAX`,
   is due again, forever, in QEMU's thread with its big lock held.

Traced with `-trace 'arm_gt*' -d int`: the last guest event is the
`cntv_tval_el0` and `cntv_ctl_el0` writes of the wait, then only
`arm_gt_recalc ... next tick 0xffffffffffffffff` and
`arm_gt_update_irq ... irqstate 1`, millions of times. QEMU's monitor
stops answering and `timeout` cannot stop it with `SIGTERM`. Without
`-icount` the CPU sleeps until the timer and nothing warps; x86_64's
LAPIC timer is one-shot and is not re-armed when it fires. The server
load is the only `-icount` run in which the boot CPU waits for its
timer (the instruction-count benchmarks never idle), so only it hung,
even with 10 cells for 1 s. QEMU 10.0 dropped the warp from
`timerlist_rearm` (it is in v9.2.0, not in v10.0.0); the CI runners and
Ubuntu 24.04 have 8.2.

| Option | Under `-icount` | Elsewhere |
|---|---|---|
| **A second timer that never fires: the physical timer, masked, 2^32 s ahead (chosen)** | the fired virtual timer is never the first, so step 2 does not warp | one write of two registers per CPU at boot; masked, it raises nothing (under KVM, whose physical timer is emulated, a masked timer arms nothing on the host either) |
| `sleep=on` for AArch64 | finishes, but idle time follows the host's clock: the figures are no longer counts | — |
| Idle with `wfe` or a spin instead of `wfi` | QEMU runs the loop: idle costs instructions and wall time | an idle CPU burns power on real hardware |
| Require QEMU 10 | — | the CI runners and the documented setup have 8.2 |

`irq::init_cpu` arms it once the CPU's GIC interface is set up, on the
boot CPU and on each secondary, through `CNTP_CVAL_EL0` and
`CNTP_CTL_EL0` (`ENABLE | IMASK`). EL1 may use the physical timer:
`CNTHCTL_EL2.EL1PCEN` is set at boot when the kernel is entered at EL2,
and no EL2 is present otherwise. The deadline is 2^32 seconds of counter
ticks after the physical count, under QEMU's `INT64_MAX` nanoseconds.

## D3. What is left: the workload's shape

After D1, with and without the host's operations (the suspend, resume,
fork and kill every 10 ms, about 125 µs together, turned off for the
trial by making their period an hour):

| x86_64 | sched p99 | wake p99 |
|---|---|---|
| Pre-#181 with D1 | 23.6 µs | 34.8 µs |
| Main with D1 and D2 | 37–41 µs | 57–61 µs |
| Pre-#181 with D1, no host operations | 0 | 14 µs |
| Main with D1, no host operations | 29 µs | 39 µs |

Without host operations, more than 99 % of pre-#181's runs found the
CPU free: a pair was two threads of one cell, so a `ping`'s round trip
was a thread switch inside its slice. Since #181 it is three runs of two
cells through the run queue: the `ping` sends and waits, the `echo`
(woken by the send) answers and waits, the `ping` (woken by the answer)
reads it and sleeps. The two wake-ups happen while the CPU is busy with
the cell that sent, so each waits for the end of that slice and for what
is queued: 24,200 of the 74,400 runs per load, scheduling p50 1.2 µs
and p99 29 µs, against 0 and 29 µs for the other runs, which mostly
find the CPU idle (it idles 65 % of the load). That is the cost of
talking across cells, which the workload now measures on purpose (task
2.8a of `add-cell-hierarchy`), not a kernel cost. The host operations
add the same on both: a deadline that passes during them waits up to
125 µs, about 1.2 % of the time.

A hand-off (the receiver of a socket change runs before the queue when
the sender blocks next, as Linux does for synchronous wake-ups) would
shorten the wake-ups of the `ping` and `echo` workers at the expense of
the cells queued before them: a scheduling policy, for its own change.

## D4. Before and after

Server load, 4,000 cells, `--accel icount`, three boots each:

| | sched p99 | sched p99.9 | sched max | wake p99 | wake p99.9 | wake max |
|---|---|---|---|---|---|---|
| x86_64 `qemu-microvm`, main | 45–53 µs | 1.4–2.0 ms | 2.0–7.7 ms | 94–111 µs | 7.1–7.3 ms | 9.4–9.6 ms |
| x86_64 `qemu-microvm`, this change | 37–41 µs | 106–156 µs | 0.36–1.8 ms | 57–61 µs | 156–344 µs | 1.8 ms |
| AArch64 `qemu-virt`, main | never finishes | | | | | |
| AArch64 `qemu-virt`, D2 alone (one boot) | 51 µs | 1.4 ms | 6.1 ms | 94 µs | 5.5 ms | 7.5 ms |
| AArch64 `qemu-virt`, this change | 35 µs | 78–106 µs | 0.26–1.4 ms | 53–59 µs | 139–172 µs | 1.3–1.4 ms |

Operations per second, cells, memory per cell and system-call latencies
do not change (x86_64: 18,290 to 18,300 operations per second and
29,600 bytes per cell on both). The trims that are left (1.4 to 1.8 ms)
are the maxima. `bench/baseline.json` is not changed here.

## D5. The 1-CPU test VM gets 160 MiB

The pull request's first CI run failed `ktest` on x86_64 `qemu-q35` in
`proxy_past_the_ceiling_refused` (`placed: NoMemory`, a kernel heap
allocation refused), which main passed. This change does not take that
memory: free memory before the test, measured with temporary output
(removed), with CPython, Node.js and MicroPython embedded as in CI, on
x86_64 `qemu-q35`:

| | free KiB | kernel heap pages |
|---|---|---|
| main (`ab8fa4f`), two runs | 74,740 / 74,784 | 359 / 348 |
| this change merged into main, two runs | 74,912 / 74,888 | 316 / 322 |

The test gives a domain a 64 MiB limit, set aside on top of the kernel's
8 MiB reserve: 73,728 KiB of the 74,700 or so free, about 1 MiB to spare
locally and less in CI (74 MiB usable there against 75 MiB here, its
CPython being built by another compiler). The kernel heap's pages vary by
tens of pages between two runs of the same kernel, so the test fails or
passes by chance on either side; #192 measured the same margin for
`ktest-smp` and gave that VM 160 MiB. The 1-CPU `ktest` VM now gets the
same (`KTEST_MEMORY_MIB` in `xtask/src/lib.rs`); no test changes.

