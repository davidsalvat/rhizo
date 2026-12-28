# Design

## D1. Memory for one step at a time

`Tree::plan_egress`, `plan_reparent` and `plan_cpus` make the new policies
of a subtree before the tree changes. They now take a function they call
before each step that allocates, with the most bytes the step takes: the
policies of one cell, or a list with an entry for each cell. The kernel's
function sets those bytes aside, so that no other CPU takes them in between,
and lets go of what is left of the step before. When it says no, the plan
ends with `NoMemory`: what was made is dropped, and the tree is as it was.

- **Not one sum for the whole request.** What an intersection comes to is
  known once it is made, and most cells of a moved subtree keep their
  policies. A sum of the most each could take would refuse moves that take
  nothing.
- **A cell whose policies are within the new ones already** keeps them, and
  nothing is asked for it: one without egress or ceiling, or one narrowed
  before.
- **A small request passes on a full machine,** by the rule the room for a
  move's shares already follows: a parent can cut its child's network then
  too. A request over many policies is refused there, and the same is done
  from the leaves up, a cell at a time: the request for the cell above then
  finds nothing left to make, and makes no list of the cells.

A narrowing that is refused has not happened: the cell keeps the wider
policy it had, and runs under it. So the refusal reaches the asker as an
error of its own (`ENOMEM`), never as done in part, and one asked by a cell
is an audit record, like the requests refused with `EACCES`.

## D2. One narrowed policy for the cells that share one

The narrowed policy depends on the policy a cell has and on the cell above
the subtree, which is one for all. So the plan sorts the cells of the
subtree by the policy they point to, makes one new policy for each group,
and gives it to every cell of the group. Copies of a cell point to one
policy, and still do after a narrowing or a move. Sorting costs a list with
an entry for each cell; a cell without children, the usual move, skips it.
Cells whose policies are equal but not the same one are not looked for.

A cell may later leave for another domain with a policy it shares, as copies
of a cell do today. Nothing passes between the domains by it: a policy never
changes once made, no cell can see which others hold the same one, and what
a cell counts and what its calls do are the same whether it is shared or not. The
count of its holders changes only with the tree or with a copy, never at a
switch or a packet.
