## ADDED Requirements

### Requirement: Bytes per fork metrics
`cargo xtask bench` SHALL report the memory one warm fork takes, in
bytes: `workload.python_fork_bytes` (MicroPython),
`workload.node_fork_bytes` (Node.js, when built) and
`workload.agent_branch_bytes` (one branch of the CPython agent, when
built), each the median over the warm rounds of the most frames in use
during the fork above those in use before it.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel with MicroPython built
- **THEN** the results contain `workload.python_fork_bytes`, below 512 KiB
