# Design

## D1. One place

`enforce` is what every narrowing calls: `set_egress`, `set_floor`,
`set_index` and `rename_network`. It now begins with `deny_closing`, which
looks at the connections `smoltcp` still closes. The lease calls `enforce`
as `set_floor` does.

## D2. Which rule holds a closing connection

- A network's own policy changed: that policy, for the connections of that
  network.
- The floor changed: the floor alone. The policies did not change, so
  nothing they deny is left open, and a cell that ended has none: asking for
  its policy would cut its last bytes at any change of the floor.

A builder that ended is no builder any more, so a change of the floor may
cut what it had left to send to the package proxy. Its module is then
already saved, or its build failed.

Keeping the policy of an ended cell until its connections closed lost: a
row per ended cell to keep and bound, to allow what the host changed the
floor against.
