# Proposal

## Why

A cell with the promote right can make a descendant a root, and a cell
may carry `on_parent_end = promote`. Memory, CPU time, sockets,
descendants and the network budget leave the former ancestors' limits
with it, so a promotion creates none of them ("Promotion moves
resources, never creates them"). Limits that are not amounts are not
covered, and a cell can shed them:

- **Deadline.** It acts on the subtree at expiry. A cell under a
  deadline forks itself, promotes the copy, and the copy runs on with
  none.
- **CPU cap.** It bounds a subtree. A child inherits its value, and a
  promoted child keeps it as a cap of its own: a cell capped at 0.25 CPU
  that promotes three copies has four times 0.25.
- **CPU weight.** Domains share the CPUs by their roots' weights. Each
  promoted cell is a new domain with its parent's weight, so a domain
  that promotes three copies weighs four times as much.
- **Exclusive CPU set.** A promoted cell leaves the set for the shared
  CPUs, which its domain could not use before.

## What Changes

- A cell promoted by a cell, or at its parent's end, keeps the least
  time left among its former ancestors' deadlines and its own.
- A cell's request to promote out of a subtree with a CPU cap, or out of
  a domain with an exclusive CPU set, is refused and audited.
- At a parent's end, a cell with the policy `promote` goes no further
  than its nearest living ancestor with a CPU cap or an exclusive set.
  When the capped cell is the one that ends, those it leaves share its
  cap.
- A promoted cell takes its part of its former root's weight, which the
  former root loses until the promoted cell ends.
- An add waiting for the former parent's approval is refused.
- The host's operator may still promote anything, with none of this.

## Impact

- Specs: `cell-hierarchy`.
- Code: `crates/rhizo-cap` (`tree.rs`, `tree/budgets.rs`),
  `kernel/src/cell/tree.rs`, `kernel/src/cell/modules.rs`.
- No change to the snapshot format or the control protocol.
