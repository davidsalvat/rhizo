# An approval is of the module shown

## Why

An add that needs approval waits while its approver is shown the module's
name, version and egress. Once approved, the kernel looks the module up
again and takes the newest version loaded that the policy allows. If one
was loaded, or the same version was loaded again from another file or with
other egress, while the add waited, the child is not what its approver was
shown.

## What Changes

- An approval holds for the module as loaded when it was shown. If the add
  would now get another version, or the same one loaded again, it is
  refused with `ESTALE`, and the audit record says so. The cell may ask
  again, and the approver is shown the new module.

## Capabilities

### Modified Capabilities

- `cell-modules`: what an approval covers.

## Impact

- Changed: `kernel/src/cell/modules.rs` and its in-kernel tests.
- No change of the control protocol, the snapshot format or what an
  approver is shown.
