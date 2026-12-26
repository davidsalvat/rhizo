# Proposal

## Why

An egress policy or the host's deny floor that narrows resets the open
connections it denies. Two kinds escape:

- A connection the cell has closed but that still has bytes to send. It
  goes on for up to a minute. A cell can write up to a socket's buffer to a
  peer, close, and have it leave after the host took the peer away.
- A connection to a host that becomes the gateway or a name server when the
  card's lease changes. Those addresses are always in the floor, but only
  `connect` looked at them; the open connection went on.

## What Changes

- Narrowing a policy or the floor also aborts the closing connections it
  denies. What they had left is not sent.
- A cell that ended has no policy left. Its closing connections are held to
  the floor alone, so its last bytes still arrive unless the host denied
  that destination to everyone.
- A lease that changes applies the floor again to every connection.

### Out of scope

Bytes already given to the card before the change.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `networking`: closing connections and changed leases follow the floor.

## Impact

- `crates/rhizo-net`: `enforce` and the poll that takes a lease. Nothing on
  the path of a call or a frame.
