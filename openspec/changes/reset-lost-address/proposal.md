# Proposal

## Why

When the card loses its DHCP address, or a lease gives it another,
`smoltcp` closes the connections made from the old one at its next poll
and says so to nobody. A cell waiting in `recv` or `poll` on such a
connection is woken by the lease before that, finds nothing, waits again
and is never woken: it hangs.

On Linux the connection stays open with an address the host no longer
has. A sender gives up when its retransmissions run out (about 15
minutes) and a reader waits for ever, unless it asked for keepalives.
There a user restarts the program; nobody watches an agent cell.
Differing from Linux here was decided by the coordinator (#444).

## What Changes

- The kernel resets those connections as the lease changes and wakes who
  waits on them: they get `ECONNRESET` at once and can connect again.
- A lease renewed with the same address disturbs none, as today.

## Capabilities

### Modified Capabilities

- `networking`: connections end with their address.

## Impact

`rhizo-net` (`wire.rs`). The pass over the sockets runs only when the
lease changes.
