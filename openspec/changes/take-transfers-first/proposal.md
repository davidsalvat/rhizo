# Proposal: take-transfers-first

## Why

A `save` or a `load` over a scoped socket goes through `rhizo scope`, which
copies between the kernel's connection and the descriptor its client passed
(`scoped-transfers`). The two sides are tied, and each goes at the pace of
the other.

## What changes

- **The relay takes a transfer's bytes before the kernel does.** They stop in
  a file of the relay's: a `load` is asked of the kernel once all its bytes
  are there, and a `save` goes to the client once the kernel is done. The
  kernel deals with the relay alone.
- **A bound on that file:** no transfer over a scoped socket is larger than
  the VM's memory. A `load` that announces more is refused at once.
- A `save` that fails gives its client no byte. Before, it had what came
  until then.

## Impact

- Spec: `control-plane`, three requirements more, and "Scoped transfers end".
- Code: `cli/src/scope.rs`, `cli/src/scope/transfer.rs`. The kernel, the
  protocol and what a client sends and gets do not change,
  but for what a failed `save` leaves and the order of replies (design D1).
- Disk: up to 4 files for each `rhizo scope` (its limit of transfers), each
  as large as the VM's memory at most, while the transfers last; 256 MiB
  stay free for the audit log beside them.
- Not here: a transfer at full speed still stops the cells while it lasts
  (`speed-up-snapshot-transfers`).
