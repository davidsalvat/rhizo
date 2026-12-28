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
- **A cell without egress, ceiling or a cap to lower** keeps its policy, and
  nothing is asked for it.
- **A small request passes on a full machine,** by the rule the room for a
  move's shares already follows: a parent can cut its child's network then
  too.

A narrowing that is refused has not happened: the cell keeps the wider
policy it had, and runs under it. So the refusal reaches the asker as an
error of its own (`ENOMEM`), never as done in part, and one asked by a cell
is an audit record, like the requests refused with `EACCES`.

## D2. One narrowed policy for the cells that share one

Task 1.2 writes this part before its code.
