# Proposal

## Why

An allocation refused while free memory is out with the balloon device waits
for it: a report gives its blocks back in rounds, and each round is a chance to
be served. The wait is meant to end after one second. The clock is only looked
at while no round ends, though, so a waiter that no round serves waits as long
as rounds go on ending.

## What Changes

- The wait is bounded: one second at most in all, however many rounds end
  meanwhile (D1).
- A parked cell the host operates on has its tables rebuilt where it is filed,
  before it is taken out (D2).

## Capabilities

### Modified Capabilities

- `isolation`: the wait for memory under report is bounded.
- `snapshots`: an operation refused on a parked cell leaves it as it was.

## Impact

- `memory::after_report` and what the host does to take a parked cell.
