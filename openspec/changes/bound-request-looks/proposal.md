# Proposal: bound-request-looks

## Why

The boot CPU answers the requests of cells between two looks of the host, 64
at most (`SERVED_MAX`). That bounds their number, not their time. To charge or
label what a cell asks for, the host takes the cell from the CPU that runs it
and waits until that CPU leaves its system call. On a loaded machine, with
cells that ask without end on the other CPUs, looks of 15 to 23 s were
measured (issue #549). Meanwhile the host ends no run on time and serves no
request of the operator.

## What changes

- A look stops taking requests after 5 ms, and always answers at least one.
  The rest wait for the next look, which goes on with the next asker.
- The host waits for a cell that a CPU runs without taking the scheduler's
  lock over and over, which kept that CPU from giving the cell back.

## Impact

- Specs: `cell-hierarchy`, "Kernel endpoint"; `benchmarks`, a new metric.
- Code: `Host::serve_requests` in `kernel/src/cell/asks.rs`; `Host::take` and
  `give_back` in `kernel/src/cell/{host,sched}.rs`.
- Cost: two clock reads each time requests are served; none without requests.
