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
ordinary children. A limit or a budget without a bound stays without one.

**Time past the limit.** A cell ends at the end of the slice that used up
its CPU time, so a module child can use up to one slice (two ticks, 20 ms)
more than its limit on each CPU that runs its threads. That excess is
spent like the rest, down to a budget of zero: `u` is at most what the
module budget has left once the child's reservation is back. A module that
always ends past its limit therefore costs all it used at every add. Only
what goes beyond the last of the budget is lost, at most one slice for each
CPU and each module alive at that moment. It is never taken from what the
agent may use itself.

**An add with no CPU time** is already refused, with `ETIME`
(`built-modules-answer`), so no module runs its first slice for nothing. One
with a tiny limit costs all it used, and once the budget is zero no limit
above zero fits.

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
tree without modules pays nothing.

**The life of the record.** The field is `None` until the cell's first
module child is added, and `Some` from then until the cell itself ends.
`Tree::add_module`, the only way a cell becomes a module child, writes
`Some(0)` if there is none: it makes the record then, not only its room, and
lack of memory is a refusal there (`ENOMEM`) that changes nothing. A record
with `Some`, zero included, is not empty (`Extra::is_empty`), so none of
the places that drop empty records drops it. So every parent of a module
child has its record at the child's end, and `spend` neither looks for room
nor fails. `check` verifies this for every module child in the tree.

## D3. Copies, files and moves

- **Suspend and resume in place:** the cell keeps its place in the tree, so
  nothing changes.
- **A copy** (a host fork, a template) gets the limits its source has now,
  already lowered. Its policy gets the budget in force, with nothing spent:
  one new policy for all the copies of a call, and only if something was
  spent. With the whole budget it would not fit its limits.
- **A saved file** holds the budget in force too: `Tree::spec` gives the
  policy and what is spent apart, so that a suspension needs no memory for
  another policy. The format
  does not change. In a bundle, a child's policy may then name more than
  its parent's: loading already intersects each policy with the one above.
- **A cell that moves:** see D7.

## D4. No way to renew, for now (decided by the coordinator)

A cell's module policy is set once, at `rhizo run --modules`. No request of
the control protocol changes it on a live agent, and `rhizo` can only raise
the agent's own limits. So an agent whose module CPU time is spent adds no
more modules until it is run again with a larger budget. A renewal needs a
new request, and so a protocol version: a change of its own if operators
ask for it.

`Tree::set_modules`, which only `run` and tests use, sets `module_spent` to
zero with the new policy, whose budget must fit the limits left, as today.

## D5. What the operator sees

`rhizo ps --tree` is the only place that shows a cell's module budget, from
the policy in `TreeInfo`. It shows the budget in force: the CPU time not yet
spent, with what live modules reserve still counted in, as for memory and
children today. The kernel fills the same field with another number, so the
protocol does not change. `rhizo module list` shows the modules loaded, not
budgets, and `/run/rhizo` shows an agent none. An agent learns that its
budget is short from `EDQUOT`, as today.

## D6. Rejected

- **A budget per period** (so much CPU time an hour): a new kind of limit,
  and a CPU cap already bounds the rate.
- **Taking it from the agent's own CPU time instead:** the agent would pay
  from what it has for itself, with the module budget untouched. The
  budget would still not bound what modules use over its life.
- **Charging while the module runs:** no reservation would be needed, but
  every slice would write to its parent's record, and the end of a cell is
  the one place where the amount is final.

## D7. A move pays for the time used so far

Until now a cell that moved kept its count of CPU time. Its old parent got
the whole reservation back, and the new one reserved the whole limit and
paid at the end for all the count, time used elsewhere included: before the
move, and even before a load, as a file loaded as a root brings its count.
The first version of this change kept that rule for module children. It
contradicts the spec, by which a parent pays only for what a cell used
under it, and lets the old parent, or the module budget, off for free. So
the rule changes for every cell, module child or not:

**When a cell moves by `reparent`, the time its subtree used is spent
where it was used, and it goes on with what is left.** For the cell and
each of its descendants, having used `u` itself:

- its own limit falls by `u`, up to what the cell may use itself (its limit
  less what is reserved from it), and so does that of each cell above it, up
  to the old root: `Tree::spend(cell, u)`, the rule of D1 one cell lower. A
  module budget on the way falls too;
- what is left of `u`, time past its limit, is spent by its parent as at a
  cell's end: by its module budget for a module child (D1), and else by what
  the parent may use itself (below);
- its count starts again from zero.

Then the move is the one of today, with the smaller limits. What each cell
may still use does not change, in the subtree or above it, but for the
parent of a cell that went past its limit. The old parent
gets back only the rest of the reservation; the new one reserves that rest
and pays only for what is used under it. At the root of a domain nobody
above pays, and the limit falls all the same.

It holds whoever asks for the move, so there is one rule. For a promotion
at a cell's request it changes no sum: the ancestors' limits lose the time
used and then the rest of the reservation, the whole reservation in all, as
today. A promotion that follows from a parent's end stays as it is. It
gives no time back: the new root keeps its limit together with its count,
and its whole limit has left the cells above.

**A cell with nothing left.** `spend` takes at most what the cell may still
use itself, so its limit falls to what its children reserve, and to zero
without any. Zero is a limit, not the lack of one (that is `u64::MAX`), and
no move turns one into the other. The move is not refused, as the tree
refuses nothing to a cell whose time is over: the cell ends after its next
slice, as it would have without the move.

**Time past the limit.** A cell can have used `e` more than its limit let
it: at most one slice for each CPU that ran its threads, or more if its
limit was lowered below what it had used. No reservation covers `e`, so it
comes out of what its parent may use itself, whose limit and those above it
fall by `e` as well: here a parent does lose something it could still use.
It is what happens at a cell's end today. The parent loses at most all it
may use itself. If `e` is more than that, the rest is lost, as in D1: it is
never taken from another child's reservation nor from the cells above. A
parent left with nothing ends after its own next slice.

**The exact sums.** For each cell, let `own` be its limit less what is
reserved from it, and `u` its count. For each cell `c` of the subtree,
`e(c) = u(c) - min(u(c), own(c))`. For each cell `p`, let `E(p)` be the sum
of `e` over its children in the subtree that moves, module children apart:
theirs falls from what is left of `p`'s module budget. Then after the spending
and before the move, with `f(p) = own(p) - min(u(p), own(p))` in the
subtree and `f(p) = own(p)` above it:

- `own(p)` is `f(p) - min(f(p), E(p))`;
- the limit of `p` is that plus what is reserved from it, each reservation
  being its child's new limit (a module budget: less what its module
  children spent);
- a limit or budget without a bound stays without one.

The order in which the cells are looked at does not matter: a cell's
spending changes `own` only for itself, and its excess only for its parent.
All own counts are spent first and then all excesses.

**All or nothing.** `plan_reparent` gets the counts, checks the new parent
with the limits as they will be, and changes nothing. `make`, which cannot
fail, spends and moves. The kernel resets the counts after `make`, by
taking off what was planned, not by writing zero: a slice that ends in
between counts in the new place. It does so before it lowers the quotas, so
that no cell that runs meanwhile is over its own, and a cell that ended
meanwhile has its count lowered where it waits to be applied to the tree. So a move refused for its budget, its
handles, its private copies or lack of memory changes no count.

**Its children.** A cell's count holds only its own use: what its ended
children used left its limit when they ended. Live children have their own
counts, and each is spent at the move like the cell's. A child's limit and
the limit it is reserved from fall by the same amount, and a cell's own use
is taken only from what no child reserves, so the reservations always fit.

**Suspended cells and templates.** The count of a suspended cell is in its
snapshot and in `held_cpu`. The move takes off the second, and a resume in
place takes the count from there and the quota from the tree, never from
the snapshot, or the time would count twice. A file saved after the move
says the same as they do. A frozen template's count is
in its cell, and its copies get its limit, so after a move they get what it
had left. A snapshot exported before the move is a file like any other:
loaded, it has the limit and the count it had when it was taken, and
loading one again was always the operator's to do. A fork from the snapshot
of a cell still here gets the limit the cell has now.

**What shows.** `rhizo ps --tree` shows the smaller limit after a move, and
so does the cell's own `RLIMIT_CPU`, which counts from the move on like its
quota.

**Rejected:** keeping the count and telling each parent apart (a count per
place): more state per cell and in the format, for the same sums. Resetting
only the count that comes from a file: a cell saved and loaded would then
have its whole limit again.

## Cost

One look for a record per module child on the way up when a cell ends, on a
path that already walks up. The first module of a cell adds one record. No gated
count changes: `cell.crowded_end_insns` ends cells without modules.

## Risks

- An agent that worked for days on a finite module budget can now be
  refused an add. This is what the budget says, and the refusal is the
  usual `EDQUOT`. The release note names it.
- `add-cell-modules` tests compare the module budget before and after a
  module ends. Any that lets a module run with a finite CPU time budget
  must now expect it less what was used. That is this change of the spec,
  and each is listed in the pull request.
