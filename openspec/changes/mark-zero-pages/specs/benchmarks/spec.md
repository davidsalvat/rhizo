# benchmarks

## ADDED Requirements

### Requirement: Memory given up in a copy
`cargo xtask bench` SHALL report `cell.thread_end_insns`, the instructions of a
thread made, run and ended in a copy of a template whose zero pages are known,
and `workload.node_advice_bytes`, the bytes the kernel read in one warm turn of
Node.js to know whether memory given up is zero. Between the freeze and the
first copy of the Node.js benchmark the host SHALL run.

#### Scenario: Counted in a pull request
- **WHEN** `cargo xtask bench --icount-only` runs
- **THEN** its results hold `cell.thread_end_insns`

#### Scenario: Node.js
- **WHEN** the benchmark of Node.js runs
- **THEN** its results hold `workload.node_advice_bytes`
