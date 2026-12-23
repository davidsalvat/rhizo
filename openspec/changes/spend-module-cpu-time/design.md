# Design

## Today

`Host::settle` adds up the CPU time of the cells that ended and calls
`Tree::spend(parent, used)`, unless the top one was a module child. `spend`
lowers the CPU time limit of `parent` and of each ancestor, and stops at a
module child: the cells above it count their module budget whole
(`reserved_by`), so nothing changes there.

So two amounts come back that should not: what a module child used, and
what an ordinary child *below* a module child used, once that module child
ends.

## D1. The rule

Used CPU time leaves every limit it was reserved from, once. For a cell
that ended having used `u`, at each cell above it, from its parent to the
root:

- its CPU time limit falls by `u`;
- if the cell on the way up from which `u` comes is a module child, what is
  left of the module budget of its parent falls by `u` too.

The limit and the reservation fall together at each level, so what each
cell may still use itself (its free budget) does not change, as with
ordinary children. `u` is at most what the first parent has left for it: a
module child can end a slice past its limit, and that excess is not taken
from the agent. A limit or a budget without a bound stays without one.

## D2. What was spent is kept beside the policy, not in it

The policy says what the budget was; the tree keeps how much of its CPU
time is spent (`module_spent`), and the budget in force is the difference.
`modules_left`, `reserved_by` and `check` use the budget in force.

Lowering the number in the policy itself does not work:

- A child's policy must be within its parent's. An agent with ten minutes
  that gave a child a policy of eight would break that rule as soon as its
  own modules used three.
- Policies are shared between cells (`Arc`). Changing one takes memory at
  the moment a cell ends, when a refusal is not possible.

`module_spent` is one more field of `Extra` (`tree/budgets.rs`), beside the
network budget and the deadline. A node stays within its cache line, and a
tree without modules pays nothing. The record's room is made when a module
child is added, where lack of memory is a refusal (`ENOMEM`), so ending a
cell never allocates.

## D3. Copies, files and moves

- **Suspend and resume in place:** the cell keeps its place in the tree, so
  nothing changes.
- **A copy** (a host fork, a template) gets the limits its source has now,
  already lowered. Its policy gets the budget in force, with nothing spent:
  one new policy for all the copies of a call, and only if something was
  spent. With the whole budget it would not fit its limits.
- **A saved file** holds the budget in force too (`Node::spec`). The format
  does not change. In a bundle, a child's policy may then name more than
  its parent's: loading already intersects each policy with the one above.
- **A module child the host moves** is one no more. Its reservation leaves
  the module budget with what it used, as today.

## D4. No way to renew, for now

A cell's module policy is set once, at `rhizo run --modules`. No request of
the control protocol changes it on a live agent, and `rhizo` can only raise
the agent's own limits. So an agent whose module CPU time is spent adds no
more modules until it is run again with a larger budget. A renewal needs a
new request, and so a protocol version: a change of its own if operators
ask for it.

`Tree::set_modules`, which only `run` and tests use, sets `module_spent` to
zero with the new policy, whose budget must fit the limits left, as today.

## D5. Rejected

- **A budget per period** (so much CPU time an hour): a new kind of limit,
  and a CPU cap already bounds the rate.
- **Taking it from the agent's own CPU time instead:** the agent would pay
  from what it has for itself, with the module budget untouched. The
  budget would still not bound what modules use over its life.
- **Charging while the module runs:** no reservation would be needed, but
  every slice would write to its parent's record, and the end of a cell is
  the one place where the amount is final.

## Cost

One addition per level when a cell ends, on a path that already walks up.
Adding a module makes room for one record of its parent, once. No gated
count changes: `cell.crowded_end_insns` ends cells without modules.

## Risks

- An agent that worked for days on a finite module budget can now be
  refused an add. This is what the budget says, and the refusal is the
  usual `EDQUOT`. The release note names it.
- `add-cell-modules` tests compare the module budget before and after a
  module ends. Any that lets a module run with a finite CPU time budget
  must now expect it less what was used. That is this change of the spec,
  and each is listed in the pull request.
