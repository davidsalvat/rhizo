# Proposal: requests-leave-the-cpu

## Why

The kernel answers every request of the host that has arrived before it runs
cells again. While more keep arriving, no cell runs, on any CPU: the others
run cells only between two turns of the boot CPU. Nothing limits how many
requests one client has on their way, in the kernel or in the server of
`rhizo up`.

A client of `rhizo scope` reaches one cell's subtree only, yet with ordinary
requests it keeps every other cell of the VM waiting, those of other tenants
too. Measured on KVM, cells outside its subtree waited up to 0.4 s, against
0.3 to 2.5 ms with no requests (design D1).

## What changes

- **Kernel:** cells wait for at most 2 ms of requests, and the one being
  answered; then cells that are ready have the CPU for a slice before the next.
  What did not fit waits, in order.
- **Server:** all the scopes together have at most 16 requests on their way
  to the kernel, one scope at most 8, and take turns. The rest waits in the
  server, unread from the clients' sockets, and nothing is refused for it.
  The operator's own requests do not count towards the 16 and do not wait
  for a turn.
- **`rhizo scope`:** at most 64 connections at once; one more is refused with
  the reason.

The kernel's part comes first and stands alone: it does not trust the host's
tool to be modest.

## Impact

- Specs: `control-plane` and `benchmarks`.
- Code: the main loop of `kernel/src/control.rs`, `cli/src/{watch,serve}.rs`,
  `cli/src/scope.rs`. No frame changes: the control protocol keeps its
  version.
- Order: the code goes after `publish-ports` (#788), whose pace of bytes runs
  in the same loop, and after #774.
- Not here: a single long request, a `save` or `load` first of all
  (`speed-up-snapshot-transfers`, design D5), and the time cells' own
  requests take (`bound-request-looks`).
