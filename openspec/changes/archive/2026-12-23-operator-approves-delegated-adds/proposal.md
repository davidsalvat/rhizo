# Proposal

## Why

A root's adds that need approval wait for the operator, whatever its policy
says. When the root delegates its policy to a module it adds, the delegation
names its approver, and "parent" is accepted: the module's parent is the
root. An entry the operator marked `ask` is then answered by the agent it was
meant to hold back. It adds a module, delegates the entry to it, and approves
what the module asks for. The same goes one level down, for a cell whose own
parent approves for it.

## What Changes

- The adds a delegated policy has wait are answered by the operator. A
  delegation that names the parent is still accepted where it was, and kept
  with the operator as approver. `rhizo ps --tree` and the `delegated` audit
  record show `approver host`.

## Capabilities

### Modified Capabilities

- `cell-modules`: who approves for a delegated policy.

## Impact

`kernel/src/cell/modules.rs`: one policy made at a delegation. No protocol or
format change. Answering needs the `spawn` right as well as `modules`, so the
hole was open only where the operator gave a cell both.

A cell already delegated a policy that names its parent, in a snapshot an
earlier kernel took, keeps it.
