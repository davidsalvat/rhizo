# Proposal

## Why

The timing gate on main fails on `density.sched_p99_us` and
`density.wake_p99_us` since #181 (`88dcd13`, task 2.8a of
`add-cell-hierarchy`), which joined the server load's pairs by channels
between two cells. On the AMD EPYC 7763 runners the p99 went from about
0.1 ms (run 50480902653) to 5.8 ms (run 50510688016, on `88dcd13`) and
22 ms (run 50512104345, on `391163d`) on QEMU `microvm`, with `q35` and
Cloud Hypervisor the same; on the Intel Xeon 6975P-C runners it went from
0.8 to 1.3 ms to 2 ms after #184 (run 50519122296).

None of the three kernel changes of #181 causes it (design D1): the
latencies come from the load itself. Each worker sleeps one period after
its operation ends, so any wait for a CPU moves all its later operations.
A `ping` worker's round trip now runs three slices of two cells, and each
one goes to the back of the run queue: when the queue is busy, every
`ping` in it sends first, then every `echo` answers, then every `ping`
reads its answer and sleeps. Their operations end together, so they come
due together one period later, faster than the CPU can serve them: the
queue grows again, and bunches them again (design D0).

## What Changes

- The `worker` cell keeps its operations one period apart from its
  first, which stays at a random point of the first period: it sleeps
  until an absolute time (`clock_nanosleep` with `TIMER_ABSTIME`), so an
  operation that waited for a CPU moves none of the next. Each worker
  still runs one operation per period for the load's duration.
- `sleep_until` moves from the `colluder` cell to the cells' runtime,
  which both use.
- An in-kernel test, `a_late_worker_keeps_its_schedule`: a worker kept
  from running for two and a half periods still runs its operations.

### Out of scope

- `bench/baseline.json` (held by another pull request): the change
  brings the latencies back under the existing baselines, which stay.
- The end of the load, when every worker exits within one period, still
  costs more than before #181: each pair's end goes through
  `Net::grant_gone`, which scans every socket (design D4 of
  `index-grants-per-cell`).

## Capabilities

### Modified Capabilities

- `benchmarks`: the server workload's workers keep their schedule.

## Impact

`cells/src/bin/worker.rs`, `cells/src/lib.rs`, `cells/src/bin/colluder.rs`,
`kernel/src/tests/density.rs`, `bench/README.md`. The kernel is
unchanged; the server load's metrics measure the kernel's latencies again
rather than bursts the load made.
