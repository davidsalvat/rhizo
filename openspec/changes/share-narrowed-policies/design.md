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

## D3. The networks follow in one pass

After a change, the network of each cell of the subtree gets its cell's
policy, and connections the new one denies are reset. The policies are kept
in the order of their networks, so one is found by search, for a packet too,
and `Net::set_egresses` sets those of many networks with one pass over the
policies and one over the sockets. Only cells whose egress policy changed
are given to it (`Tree::repoliced`): a parent that narrows a crowd again
takes no lock.

The kernel gives it some thousands at a time and lets go of the sockets' lock
in between. What holds between two batches:

- **Until when the old policy counts.** The request is answered after the
  last batch, and every CPU finds a policy under the same lock: once a parent
  is told its child is cut, no CPU sends for it. Before the answer, a cell
  whose batch has not come may still send as before the request.
- **No other change comes between.** A change of the tree, a fork, a resume
  and a placement all need the host, borrowed until the last batch. Each
  batch still reads the policy from the tree, not from the plan.
- **A new socket** of a cell not reached yet has the old policy until its
  batch, which looks at every socket there then.
- **Open connections** a policy denies, closing ones too, are reset under the
  same hold of the lock that sets it.
- **A cell may end on another CPU.** Its network's policy goes with it, and
  once more when its node leaves the tree, as a batch may have come in
  between. Identifiers are not used twice, so no other cell meets it.

A copy takes its policy from the tree, never from its source's network. A new
child's network gets its policy before the child first runs: this order comes
from reading the code, as 300 children that sent at once on 4 CPUs did not
tell it from the other.

## D4. The CPU cap is in the node

A cell's CPU cap was part of its policies, so lowering it gave the cell a
record of its own. A promotion or a move under a cap lowers the cap of a
whole subtree, and what is left to do then must not fail. The cap is now in
the cell's `Node`, where lowering it takes no memory: `apply_lag` cannot be
refused for memory, and cells with other caps can share one policy record.

`Node` stays at its 64 bytes: its depth (at most `DEPTH_MAX`, 16) and what
happens to it when its parent ends share a byte, read and written through its
accessors only, which check the bound where a depth is written. The snapshot
format and the control protocol carry the cap as before.

What a promotion by a walk still makes, a policy with the new weight of each
top and the lists of those promoted, is asked for in one piece before any of
them is promoted. Refused, none is, and they end with the rest, told "no
memory to keep it", as D2 of `tree-in-parts` has it.
