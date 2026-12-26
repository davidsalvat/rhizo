# Proposal

## Why

A connection to an outside address that nobody answers is given up after
20 s and reports `ECONNREFUSED`, as if a machine had refused it. Linux
reports `ETIMEDOUT`, and programs tell the two apart: a refusal is worth
trying again at once or means that the service is down, a timeout means
that the address cannot be reached.

If no machine has the address on the local network, the connection never
reports anything: a cell blocked in `connect` waits for ever.

## What Changes

- A connection given up while it opens reports `ETIMEDOUT`, and wakes who
  waits for it, whether or not a machine has the address.
- A cell suspended or forked before it was told is told afterwards.

## Impact

- Specs: `networking`.
- Code: `crates/rhizo-net` (`wire.rs`, `lib.rs`, `record.rs`).
- Snapshot format: one more socket state in version 21, which is the one
  `keep-datagram-peer` makes. No other version.
