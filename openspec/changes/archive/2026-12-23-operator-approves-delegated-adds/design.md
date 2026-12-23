# Design

## D1. The operator answers for every delegated policy

The rule is one sentence: a policy a cell gives has the operator as approver.
It is written in the policy when the delegation is made, after the check
that it is within the delegator's as asked. So a delegation naming the parent
under a policy naming the host is still refused (`EACCES`), and a snapshot, a
copy or a move in the tree keeps the approver, since a policy naming the host
only ever narrows to itself.

This changes design D3a of `add-cell-modules`, which let a non-root
delegator approve. Rejected:

- **Only for a root.** The design already said so for a root and the code did
  not do it. A cell whose parent approves for it could still answer in its
  parent's place through a module.
- **The delegator's own approver, found by walking up at each add.** It keeps
  a supervising cell in charge of its agents' modules, but depends on the
  mark that a cell is a module child, which a promotion clears, and the
  answer to "who approves" is then nowhere to read.
- **Only for entries the delegator itself must ask for.** A policy has one
  approver, not one per entry.
