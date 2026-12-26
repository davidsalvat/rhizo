# workloads

## ADDED Requirements

### Requirement: Bun in a cell
The official Linux build of a pinned Bun release SHALL run
`cells/node/demo.js` unmodified in a cell, with its JIT and compiled ahead
of time, and print what it prints on Linux. The compiled program SHALL have
no page writable and executable, nor any write-or-execute range.

#### Scenario: Compiled ahead of time
- **WHEN** the compiled demo runs in a cell
- **THEN** it prints the output recorded from Linux, exits with 0, and never had memory it may both write and execute

#### Scenario: Warm template
- **WHEN** two cells are copied from the compiled demo frozen after its warm-up
- **THEN** each prints the answer and random numbers the other does not

#### Scenario: Serving a request
- **WHEN** a client connects to a cell running `Bun.serve`
- **THEN** it receives the response the program gives
