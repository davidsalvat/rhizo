# Learn only what changed

## Why

While cells share the CPUs by weight, every change of the tree of cells makes
the scheduler learn all its queues again before the next turn: each queued cell
is looked up and put in its domain's order. The cost of a change grows with
everything that is queued, whatever it changed.

## What changes

- Domains and cells keep their place in the scheduler's tables while others
  come and go.
- A change notes the domains it changed. Before the next turn, only their
  queued cells are looked at. A change that says what already holds notes none.

No system call, protocol or snapshot format changes.

## Impact

- Spec: `scheduling`.
- Code: `crates/rhizo-sched/src/fair.rs`.
