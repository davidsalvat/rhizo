# benchmarks

## ADDED Requirements

### Requirement: Published port metrics
`cargo xtask bench` SHALL report, where the control channel is vsock,
`control.published_rtt_us` (connect to a published port, send 100 bytes and
read the answer) and `control.published_down_mib_s` and
`control.published_up_mib_s` (64 MiB from a cell, and to it).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a control kernel with a socket device
- **THEN** the results contain the three
