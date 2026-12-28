# Proposal

## Why

A save whose record does not leave the VM within a second is refused, and the
next one then waits 10 ms only, so that a host that reads nothing stops the
kernel for the longer time once. The kernel kept to the 10 ms until a record
left, also when the host had read all that waited meanwhile. On a slow machine
10 ms are not enough for a record to leave, so a save was refused though the
host read: the control step failed so on Cloud Hypervisor, once.

## What Changes

- The kernel notes how much had left its queue when it refused a save. Once
  more has left, the host reads again, and the next save has the whole second.

## Impact

- Affected specs: `control-plane`.
- Affected code: `kernel/src/control.rs`, `kernel/src/control/snapshots.rs`.
