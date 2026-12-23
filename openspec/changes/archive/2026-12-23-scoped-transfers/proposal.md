# Scoped clients save and load without choosing where the kernel connects

## Why

`rhizo scope N --socket PATH` hands a client the control protocol limited
to cell `N`'s subtree. Two holes in what `scoped` checks were found by
review:

- **`save` and `load` name a host address.** The request carries the
  address, port and token the kernel connects to. The kernel checks the
  cells of a scoped request, not that address, and its own sockets pass
  neither an egress policy nor the deny floor. A client of one subtree can
  therefore make the kernel connect anywhere the VM's card reaches, host
  services among them, and send there the bytes of a cell it holds.
- **A transfer has no bound on its whole length.** It ends after 10 s
  without a byte. One byte every 9 s keeps it alive for as long as the
  client likes, and the control loop serves no other request meanwhile
  (on one CPU, no cell runs either).

A third gap refuses what should be let through: a client that loads a
suspended cell under its own subtree cannot list, resume, save or kill it.
The cell takes its place in the tree when it resumes, so until then the
kernel finds it in no subtree.

## What Changes

- **The scoped relay opens the transfer (design D1).** `rhizo scope`, which
  runs on the host and is trusted, opens the listener itself and writes its
  own address and token into the request. The client passes a file
  descriptor with its `save` or `load`, and the relay copies the bytes
  between the two. An address in the client's request is never used.
- **A minimum rate (D2).** A transfer that moves less than 1 MiB in 10 s
  fails as stalled.
- **The audit names the endpoint (D3).** The record of a scoped transfer
  says which address and port the kernel was given.
- **A loaded cell waiting for its place counts as inside (D4)** when the
  parent it will take is inside, for `list`, `resume`, `save` and `kill`.

## Impact

- Specs: `control-plane` ("Scoped host access", "Save", "Load").
- Code: `cli/src/scope.rs`, `kernel/src/control/tree.rs`,
  `kernel/src/cell/transfer.rs`. The control protocol and the snapshot
  format keep their versions.
- Order: the code follows task 2.1 of `diff-save`, which changes `save` in
  the same kernel files. `save --track` and `--since` go through the same
  relay.
- Breaking for scoped clients that passed their own listener's address:
  their `save` and `load` are refused, with the reason.
