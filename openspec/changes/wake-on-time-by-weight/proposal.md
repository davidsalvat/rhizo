# Proposal

## Why

While cells share the CPUs by weight, a cell that sleeps often can wake much
too late on a machine with several CPUs, and the delay grows the longer the
machine runs. In a simulation of the scheduler with 4 CPUs, 8 domains that
compute and one cell that sleeps 1 ms at a time, the median delay is 0.8 s
over the first thousand sleeps and 2.5 s over the second. Round robin gives
21 ms.

The scheduler keeps one virtual time for a domain, and a clock for each CPU.
The clocks drift apart, since each goes on by the work of its own CPU, and a
domain's time is compared with whichever clock it meets.

## What Changes

- A domain's virtual time is kept as its distance from each CPU's clock. A
  domain that wakes, or whose cell goes on on another CPU, is as far ahead of
  that CPU's clock as it was of the one it last ran by.
- `scheduling` states how long a cell alone in its domain can wait for a CPU.

**What a user can notice:** with weights, caps or cells below others, on
several CPUs, a cell that sleeps and wakes runs as soon as it does round
robin.

## Impact

- Specs: `scheduling`.
- Code: `crates/rhizo-sched/src/fair.rs`.
