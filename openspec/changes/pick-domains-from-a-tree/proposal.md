# Pick domains from a tree

## Why

By weight, a CPU chooses the domain to run among those with work on it. A tree
finds it in no more looks than a few for each of its levels.

## What changes

- A CPU with more than 64 domains with work keeps them in a balanced tree, and
  a turn looks at a few on each of its levels. With fewer it looks at each: that is less
  work.
- The choice is the same, but for a rounding and for ties (design D4).
- A new metric, `cell.switch_1k_domains_insns`: a switch among 1,000 domains.

No system call, protocol or snapshot format changes.

## Impact

- Spec: `scheduling`.
- Code: `crates/rhizo-sched/src/fair.rs` and `fair/tree.rs`; a benchmark.
