## ADDED Requirements

### Requirement: Server workers keep their schedule
Each worker of the server workload SHALL run its operations one period
apart from its first, which comes at a random point of its first period:
an operation that waits for a CPU SHALL NOT move the times of the next,
and those whose times passed meanwhile run at once.

#### Scenario: A late worker
- **WHEN** a `worker` running 1 s of 100 ms periods is kept from running from 300 to 550 ms after its wake
- **THEN** it exits with 0 after 9 or 10 operations, not 8
