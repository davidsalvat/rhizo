# benchmarks

## MODIFIED Requirements

### Requirement: Server latencies after the start
The server workload's scheduling and wake-up latencies SHALL count from the
first moment after its load starts at which no cell runs or waits for a
CPU: before it, the workers made ahead of the load all run for the first
time. A load that never reaches such a moment SHALL count them from its
start. The breakdown line SHALL report when that moment came as
`settle_ns` (0: never).

#### Scenario: Cells runnable at the start
- **WHEN** counting starts with a cell that yields 2,000 times, then four cells that sleep 250 ms start
- **THEN** the yields are not counted, and the four wake-ups and their scheduling are, with once more for each time one of the four is preempted and queues again

#### Scenario: Counting from the start
- **WHEN** the same cells run without waiting for that moment
- **THEN** the yields are counted too
