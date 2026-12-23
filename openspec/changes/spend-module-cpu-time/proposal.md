# Proposal

## Why

An agent's module budget has a part for CPU time, described as "CPU time
over the agent's life" (`add-cell-modules`, design D3). It does not work
that way: when a module child ends, its whole CPU time limit goes back to
the budget, what it used included. An agent with a budget of ten minutes
adds a module, lets it run for ten minutes, removes it and adds it again,
without end. Neither the module budget nor the agent's own CPU time limit
ever bounds it, and nor does any limit above.

The same was fixed for ordinary children: what they used leaves the limit
of their parent and of every cell above it ("CPU time spent through
children"). Module children were left out because the fix does not fit
them as it is: their reservation comes from the module budget, which is
part of the policy, and that part is counted whole in the limits above.

## What Changes

- The CPU time a module child used, alone or through cells below it, is
  gone from its parent's module budget when it ends, and from the CPU
  time limits of the parent and of every cell above. The rest of its
  limit comes back, as today.
- An add that does not fit what is left is refused with `EDQUOT`, as an
  add over the budget is today.

**What a user can notice:** an agent that adds and removes modules for a
long time can now run out of module CPU time, if its policy sets one. The
operator gives a policy only at `rhizo run`, so nothing renews the budget
of a live agent (design D4).

## Impact

- Specs: `cell-modules`.
- Code: `crates/rhizo-cap` (`tree.rs`, `tree/budgets.rs`),
  `kernel/src/cell/tree.rs`.
- No change to the snapshot format or the control protocol: a saved
  agent's policy says what is left of its budget.
