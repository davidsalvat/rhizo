# Proposal

## Why

A CPU chooses among the domains with work in its queue by their weights. For a
domain with cells on several CPUs, what counts on one of them should be the
cells it has there and what they used there, so that each cell gets time on the
CPU whose queue holds it.

## What Changes

- A domain has an account on each CPU: a part of its weight, by its cells there,
  and the CPU time used there. The parts add up to the weight.
- `scheduling` states what every cell with work gets, on any number of CPUs,
  before anything is said of how evenly the queues are filled.

**What a user can notice:** with weights, caps or cells below others, on several
CPUs, each cell with work runs again within a bounded time, however the other
cells of its domain are spread.

## Impact

- Specs: `scheduling`.
- Code: `crates/rhizo-sched/src/fair.rs`, and what it is told in `lib.rs`.
- Round robin, CPU caps, exclusive CPU sets and the snapshot format do not
  change.
