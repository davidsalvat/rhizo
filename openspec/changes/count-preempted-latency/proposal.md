# Proposal

## Why

`latencies_count_from_the_first_idle_moment` failed on a busy host (#228):
it counted five scheduling latencies for four cells that slept and woke.
One had been preempted after it woke, joined a run queue again and waited
for a CPU once more. That is a scheduling latency (joined a run queue to
running), but the scenario the test follows does not say so, and the test
took four cells for four latencies.

## What Changes

- The spec says that a cell preempted queues again and counts again.
- The kernel counts the cells that join a run queue with no event
  (preempted or yielding) while it measures latencies, so the test keeps an
  exact number on any host.
- What the kernel measures and reports does not change.

## Capabilities

### Modified Capabilities

- `benchmarks`: which scheduling latencies count after the start.

## Impact

- `kernel/src/prof.rs`, `kernel/src/tests/net.rs`
