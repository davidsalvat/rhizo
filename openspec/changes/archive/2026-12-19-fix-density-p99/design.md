# Design

## D0. What the latencies wait for

The server load (`kernel/src/workloads.rs`) runs on one CPU in CI. Its
latencies are counted from the first moment after the start at which no
cell runs (`settle_ns`), so they hold the load's steady state only.

Since #181 a pair is two cells, `ping` and `echo`, joined by a channel
the host grants them. A `ping` operation sends a message (waking `echo`),
waits for the answer, and sleeps one period from when it reads it. A
woken cell joins the back of the run queue (`wake_all` in `kernel/src/cell/sched.rs`). While
the queue holds `N` cells, one round trip therefore goes through the
queue three times: `ping`, then `echo`, then `ping` again. Every `ping`
queued in a burst sends first, every `echo` answers after them, and every
`ping` then reads its answer and sleeps, one short slice after another:
their operations end together, a few microseconds apart, however far
apart they were due. One period later they all come due again at that
pace, faster than the CPU serves a whole round trip, so the queue grows
again and bunches them again. Before #181 the two ends were two threads
of one cell (design D5 of `add-cell-hierarchy`), and a round trip was one
slice: a burst ended spread out as it came, and faded.

Measured with QEMU's instruction counting (`--accel icount`, one
nanosecond of guest time per instruction, so a run does not depend on
the host's load) at 4,000 cells, where the guest is about as busy as the
CI runners at 10,000 cells, through a temporary histogram of the samples
over 50 µs by the time they were queued:

| Kernel | `sched_p99` | `wake_p99` | Samples over 50 µs, first 0.8 s of the load | Same, last 0.3 s |
|---|---|---|---|---|
| `e402e34` (before #181) | 26 µs | 41 µs | 62 | 180 |
| `be2e5e1` (main) | 1,311 to 1,442 µs | 1,901 to 2,228 µs | 1,116, in bursts 200 ms apart | 1,370 |

The samples of main's bursts are deadlines queued at about one every
5 µs, each waiting longer than the one before: a queue fed faster than it
drains. The first burst comes one period after the end of the start, when
the cells whose first deadline passed while the start ran (and which ran
together at its end) come due again.

## D1. Not the kernel changes of #181

#181 also changed the kernel in three places. Each was reverted alone on
main, at 4,000 cells under `--accel icount`:

| Reverted | `sched_p99` | `wake_p99` | Note |
|---|---|---|---|
| none (main) | 1,311 to 1,442 µs | 1,901 to 2,228 µs | |
| a receive wakes the sender's waiters again (`Net::recv_message`) | 918 µs | 1,376 µs | 12,000 wasted wake-ups |
| `with_net_noted` back to `with_net` | 1,311 µs | 31,457 µs | wake-ups counted from stale changes: what it fixed |
| `Grants::inherit` checks the copies before returning early | 1,180 µs | 1,769 µs | |

None brings the p99 back: the cause is the load's schedule (D0).

## D2. Keep each worker's schedule

| Option | Effect | Cost |
|---|---|---|
| A woken cell runs before the queue (a wake-up boost) | Round trips skip the queue; any other burst still bunches | A scheduling policy change, with its own spec, fairness and every other benchmark to check |
| The two ends of a pair back in one cell | Not what task 2.8a measures (pairs of cells joined by channels) | — |
| **Each worker sleeps until absolute times one period apart (chosen)** | A late operation moves none of the next: the phases drawn at random at the start stay, and no burst can feed the next | `clock_nanosleep` with `TIMER_ABSTIME` instead of `nanosleep`: no more system calls |

The worker's first operation still comes at a random point of its first
period; each next one is due one period after the previous one was due.
One that waited for a CPU runs late and the next keeps its time; those
whose time passed while a worker waited run at once, so each worker
still runs one operation per period for the load's duration. The
kernel, the load's mix and its host operations are unchanged.

`sleep_until`, which `colluder` had for its own schedule, moves to the
cells' runtime, which both use.

## D3. Before and after

At 4,000 cells under `--accel icount`, two runs each:

| | `sched_p99` | `wake_p99` | `sched_p999` | `ops` |
|---|---|---|---|---|
| main | 1,311 and 1,442 µs | 2,032 and 2,228 µs | 3.1 and 3.4 ms | 59,992 and 59,996 |
| this change | 47 and 47 µs | 98 and 102 µs | 1.7 and 1.8 ms | 60,000 and 60,000 |
| `e402e34` (before #181) | 26 µs | 41 µs | 0.6 ms | 59,993 |

What stays above `e402e34` is the end of the load (D0's last column),
when every worker exits within one period and each pair's end scans
every socket (`Net::grant_gone`, design D4 of `index-grants-per-cell`).

Without KVM, TCG at 10,000 cells cannot run the load in time (the guest
is never idle, and the latencies never settle), on main as with this
change: only the CI runners measure it at full size, which the timing
gate on main will show.
