# Design: built-modules-answer

## D1. The least limits of a built module

Those of `rhizo chat`'s `python`, the same interpreter serving the same
interface: 32 MiB, two sockets, no CPU limit. They are in the manifest, so
they are part of what `rhizo module approve` signs, `rhizo module review`
prints them, and an approval shows the limits the child would get.

They never give more than the agent has: `Host::add_for` refuses limits past
the entry's caps or what is left of the module budget (`EDQUOT`), and
`Tree::add_module` carves the child from that budget, itself carved from the
agent's limits.

`cpu = "unlimited"` is new because a manifest could not say it. A finite time
would end a long session in the middle of a request, with the same `EPIPE`.
The cost: an agent whose policy bounds CPU time (`[budget] cpu` or an entry's
cap) is refused with `EDQUOT`, before anything is made. Its operator leaves
the bound out, or signs a manifest with a finite `cpu`.

## D2. A child that cannot run is refused

| Missing | Error | Refused when |
|---|---|---|
| memory | `ENOMEM` (12) | always |
| CPU time | `ETIME` (62) | always |
| sockets | `ENOBUFS` (105) | the child is given a channel at birth, as a module always is |

The reply holds an error number and nothing else, and a text would need a new
protocol version. No other refusal of `add` or `spawn` uses `ETIME` or
`ENOBUFS`. `ENOMEM` also means that the kernel has no memory for the child;
the client's words hold for both.

A child spawned without a channel may have no sockets. A module of files alone
makes no cell, so its limits are not looked at. The check comes after the
whitelist, the module table and the limits of the module are known, and before
the budget, so it costs three comparisons.

`spend-module-cpu-time` (D1) planned to refuse a module with no CPU time under
a bounded budget with `EDQUOT`, in the tree. This refusal comes first; the
tree's check stays its own for the host's callers.
