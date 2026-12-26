# Design: bound-promotion

Extends D2, D3 and D23 of `add-cell-hierarchy` and D1 and D3 of
`add-budgets-v2`. "Promoted" below means at a cell's request, or at a
parent's end. The host's operator is bound by none of it (D7).

## Decisions of the coordinator

1. A promoted cell keeps the earliest deadline of its former ancestors.
2. A cell's request to promote out of a capped subtree is refused and
   audited; at a parent's end, promotion stops at the nearest living
   ancestor with a cap.
3. When the capped cell itself ends, its cap is split in fixed parts
   (D3).
4. An exclusive CPU set follows the rule of the cap (D4), and weights are
   split (D5).
5. The operator may promote anything, and the audit says so.

## D1. Every subtree limit, and what a promotion does to it

| Limit | Today | With this change |
|---|---|---|
| Memory, CPU time, sockets, descendants (`cells`) | Leave every former ancestor's limits (`release`) | Unchanged |
| Network rate and connections | Leave every owner above (`net_promote`) | Unchanged |
| Deadline | Shed | Kept (D2) |
| CPU cap | Multiplied | Refused, or shared at the owner's end (D3) |
| Exclusive CPU set | Shed | Refused, or stops at the root (D4) |
| CPU weight | Multiplied | Split (D5) |
| Egress, exposure ceiling | Kept; the exposure check runs on the result | Unchanged |
| Module policy | Kept, and its budget is within limits already carved. A root's adds go to the operator, which is stricter | Unchanged |
| Approver of a waiting add | Stays the former parent | The add is refused (D6) |

## D2. Deadline

The promoted cell gets the least time left among its own deadline and
those of its former ancestors, with that deadline's action. Ties keep the
cell's own. The clock runs if the promoted cell is live and stays stopped
if it is not, as for any deadline, so the time is compared as time left,
whether or not an ancestor's own clock runs.

Only the promoted cell gets it: it is the top of its subtree. Its
descendants' own deadlines stay as they are.

At a parent's end the deadlines of the cells that end with it count as
former ancestors', so they are read before the nodes go. Expiry itself
needs nothing: `kill_tree` ends a subtree from its leaves up, so no
policy `promote` acts there.

A deadline in the extras needs room for one entry per promoted cell,
reserved before anything changes, as `net_promote` does today.

**Alternative that lost:** ending promoted cells with the ancestor whose
deadline expires, by remembering that ancestor. It would be a second
relation between cells, kept across suspends.

## D3. CPU cap

**At a cell's request:** `Denied` (`EACCES`) if any ancestor of the cell
has a cap. The cell's own cap does not count: it moves with it. As a
child inherits its parent's cap, this means that no descendant of a
capped cell is promoted by a cell.

**At a parent's end:** the cell goes under its nearest living ancestor
with a cap, if there is one, instead of becoming a root. Its reservation
fits there: it was carved from the ended cell's, which that ancestor just
got back. It stays in its domain, so it takes no private copies and no
new number, and its depth only shrinks. If that ancestor has
`CHILDREN_MAX` children already, the cell ends.

**When a cell with a cap ends** and leaves `k` cells to promote below it,
each gets the smaller of its own cap and `cap / k` in whole thousandths
of a CPU, and ends if that is zero. The sum never exceeds the cap that
ended. This applies whether the cells become roots or go under another
capped ancestor, whose cap may be wider. With several caps among the
ended cells the rule is applied for each, and the smallest part holds.

The parts are fixed: when one of the `k` ends, the others do not get its
part. The operator can raise a root's cap.

**Alternatives that lost:**
- Ending them all. Simpler still, but an agent run under a cap could
  never leave a helper behind, which is what `promote` is for.
- A cap shared by several roots, as a group of its own. It is exact and
  wastes nothing, but the scheduler and the snapshots would need a new
  kind of node.
- Carving caps from the parent, as rates of the network are. Every child
  would then need a cap chosen for it, and caps would stop being a bound
  that costs nothing to inherit.

## D4. Exclusive CPU set

Only a root has a set, and its domain runs on it. The same two rules as
for a cap: a cell's request to promote out of the domain is refused
(`EACCES`), and at the end of a parent other than the root the cell goes
under the root.

When the root itself ends, its set is freed and those it leaves become
roots without one, on the shared CPUs. Nothing is multiplied: the set was
the host's to give, and the operator can give it again.

## D5. CPU weight

A cell cannot choose a weight: a child inherits its parent's. A promoted
cell takes from its former root's weight `W` the part its subtree had of
the domain, by the rule `rhizo_sched::fair::flatten` uses (a node's part
is shared by the node and its children in proportion to their weights):

    w = floor(W * part)

The former root keeps `W - w`. The request is refused (`EDQUOT`) if `w`
is zero. A cell kept at the end of a parent below the root takes its part
the same way; a part of zero ends the cell.

When the root itself ends, nobody else uses its weight, so the cells it
leaves share all of it: each gets `floor(W * part / sum of their parts)`
(coordinator's decision, in review of the implementation). With the ended
root counted among them, a program that hands over to a successor and
exits would halve the weight each time, and the eighth would end for lack
of a part. A single successor keeps `W`, and the kernel stays in round
robin.

With the default weight of 100, a cell that promotes one copy keeps 50
and gives 50.

**What it costs the others.** The kernel runs round robin only while
every cell is a root of weight 100 without a cap (`Host::by_weight`).
Otherwise it shares by weight, which costs 487 instructions more per
switch on x86_64 and 456 on AArch64 (figures of `add-cell-hierarchy`),
paid by every domain. One domain can already cause that for the others by
making a child, for as long as the child lives. After a promotion the
weights differ (50 and 50), so it goes on once neither cell has a child.

**The weight comes back.** Without more, the former root would stay at 50
after the promoted cell ended, and the kernel would share by weight for
ever. So the tree keeps, for each promoted root, whom its weight came
from:

- when a promoted root ends, the weight it still has goes back to that
  cell, if it lives and is a root;
- what the ended one had given to others is from then on owed to its own
  lender, so a chain of promotions comes back link by link;
- if the lender ended, the weight goes to nobody.

The kernel is then back to round robin as soon as every cell left is
plain again. If the lender ended first, that is when the promoted cell
ends, as with a child today. The weight owed is kept in `Tree::extras`,
beside budgets and deadlines, so a tree without promotions pays nothing;
`rekey` renames it when either cell is resumed. It is not saved in
snapshots: a loaded cell is placed by the operator, who gives its weight.
If the host sets the weight of either cell, nothing is owed any more.

**Alternative that lost:** leaving weights alone, since the spec promises
fairness between domains and a promoted cell is one. But "Many cells do
not buy CPU" is then true of children and false of promoted ones.

## D6. Adds waiting for approval

An add of the promoted cell that waits for its former parent is refused
with `ECANCELED`, as when its approver leaves (`approvals_left`), and may
be asked again: a root's go to the operator. The same holds for a cell
moved under another parent.

## D7. The operator, and the audit

A promotion by the host changes none of the above: the cell keeps its own
deadline, cap and weight, and no ancestor's. The `moved` record already
names who moved the cell. When the cell leaves an ancestor's deadline,
cap or set, the record says which.

A refused request is a `tree` record naming the limit. A cell that goes
under an ancestor instead of becoming a root is a `moved` record; one
that ends because its part is zero, or for lack of room, an `ended` one
with the reason.

## D8. The other ways to become a root

Read in the code, to be held by the tests of task 2.3. "Cell" means a
cell can cause it, so the rules hold; "operator" that only the host can.

| Way | Who | What happens |
|---|---|---|
| A suspended cell or a template whose parent or capped ancestor ends | Cell (the parent exits) | `Tree::end` moves its node at once, suspended or not, by D2 to D5. Its deadline's clock is stopped, so it keeps the time left. A resume keeps the node (`rekey`) and finds it already bounded |
| A resume of a cell that ended meanwhile (cascade) | Operator: no cell request resumes | A new root with no authority from the snapshot, as today |
| A save loaded back | Operator | Placed as `rhizo load` says; the file's deadline and limits only restrict it, as today |
| `rhizo fork` of a capped child | Operator: a cell's own fork makes a child | A sibling under the same parent, so within the cap of the ancestors |
| `rhizo fork` of a capped root | Operator | Another root with the same cap and weight: two of each, as the operator asked |
| Copies of a template made by a cell that controls it | Cell | Children of the cell that asked, within its subtree, never siblings of the template |
| Copies of a template made by the host | Operator | As `rhizo fork` |

A copy of a promoted root that the host makes is owed to nobody (D5).

## D9. What a limit on an inner cell means

A deadline or a CPU cap that the operator puts on cell B, below cell A,
holds against B and what B starts, not against the cells above B. A may
move a child C of B under itself or another of its descendants
(`reparent`). C then sheds B's deadline, and no longer shares B's cap,
though it keeps the one it has. Nothing changes there (decided by the
coordinator): every limit above A still holds, C's reservation is charged
to its new parent, and A gains nothing it could not do by running the same
program as its own child. A deadline that followed C would only look like
protection. B itself cannot move a child out of its subtree, and the
holder of a control handle on C only moves it deeper, below its parent.

Whoever needs a limit to hold puts it on the root of the domain.
`docs/cell-hierarchy.md` tells operators so.

## Risks

- A cell with the policy `promote` may now stay in its domain under an
  ancestor that never asked for it. D3 of `add-cell-hierarchy` rejected
  that for lack of budget and of consent; the budget is there here, and
  the cap or set is what the ancestor's owner asked for.
- `Tree::end` with children does more work: one walk up per promoted
  cell, at most `DEPTH_MAX` steps. Without children it is unchanged.
- Weight given to a promoted cell whose former root ended is lost when
  it ends, and so is the weight of a root that ends and leaves nobody. The
  sum never grows, which is what the rule promises.
