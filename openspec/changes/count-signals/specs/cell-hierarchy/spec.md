## ADDED Requirements

### Requirement: Signals count as the sender's CPU time
The time the kernel takes to post the signal a cell sent to another cell SHALL
count as the sender's CPU time: in its share of the CPUs, in the caps above it
and in its CPU time limit. What the target's handler does SHALL count as the
target's.

#### Scenario: A signal takes long
- **WHEN** a cell sends another a signal, and posting it takes the kernel 200 ms
- **THEN** at least 200 ms are added to the CPU time of the sender and none of them to the target's

#### Scenario: A signal that ends its target
- **WHEN** a cell sends its child a signal that ends it, and posting it takes the kernel 200 ms
- **THEN** the child ends, and at least 200 ms are added to the CPU time of the sender

#### Scenario: A signal from the host
- **WHEN** the host sends a cell a signal
- **THEN** no cell is charged the time to post it
