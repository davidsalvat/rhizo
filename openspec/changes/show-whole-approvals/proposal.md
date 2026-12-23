# Show all that an approval grants

## Why

`rhizo approvals` shows a waiting add's cell, module, version, label and
egress. Approving it grants more, and none of this is shown:

- the module's digest, and whether it is unsigned: a version is only a name;
- the memory, CPU time, sockets and cells it takes from the requester;
- the module policy delegated to it: what it may add in turn;
- whether it is files put into cells that exist, and into which module's.

The answer names a number alone. Numbers start at 1 in each VM, so `rhizo
approve 3`, typed or scripted for one VM, approves another add in the next.

## What Changes

- An approval request carries all of the above, to the operator and to an
  approving parent.
- `rhizo approvals` prints it, with a code: a digest of all it shows.
- `rhizo approve N` on a terminal shows the add and asks. Elsewhere it needs the
  code: `rhizo approve N CODE`. `deny` needs none.
- The host's answer carries back what was shown, and the kernel approves only if
  that is what waits under the number. An approval makes one child, once.
- The audit records of an approval name the module's digest, and the host logs
  the code it approved.
- Control protocol version 12 (reserved; it follows version 11 of
  `authenticate-broker-link`).

## Out of scope

- Who the operator is: any process of its user can still approve (E11).
- What `module approve` signs (E12).
- Many requests that tire the approver.

## Impact

- Specs: `cell-modules`, `control-plane`.
- Code: `rhizo-control` (`Approval`, `Answer`), `kernel/src/cell/modules.rs`,
  `kernel/src/control.rs`, `cli/src/main.rs`, and the `asker` test cell.
- No path of a cell that adds nothing changes.
