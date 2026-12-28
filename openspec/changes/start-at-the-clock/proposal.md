# Proposal

## Why

Domains share a CPU by a clock: one that wakes starts at the CPU's virtual
time, so that time it did not use is not owed back. The cells of one domain
have no such clock. Where a cell that comes starts depends on which others
happen to be queued.

## What Changes

- A domain has a clock on each CPU. A cell that comes, new, resumed or woken,
  starts at its domain's clock, and time a cell did not use is not owed back.
- `scheduling` states what the cells of a domain get while others of it come
  and go.

**What a user can notice:** with weights, caps or cells below others, a cell
keeps its part of its domain whatever its siblings do, and one that runs
briefly and often gets its part beside busy ones.

## Impact

- Specs: `scheduling`.
- Code: `crates/rhizo-sched/src/fair.rs`.
- The snapshot format does not change: a resumed cell starts as a new one.
