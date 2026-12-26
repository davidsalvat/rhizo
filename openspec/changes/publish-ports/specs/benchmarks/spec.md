# benchmarks

## ADDED Requirements

### Requirement: Published port metrics
`cargo xtask bench` SHALL report, where the control channel is vsock,
timed at the frames of a published connection,
`control.published_rtt_us` (connect, send 100 bytes and read the answer) and `control.published_down_mib_s` and
`control.published_up_mib_s` (64 MiB from a cell, and to it), and
`control.loud_port_wait_us` (the longest a cell that computes for a second
waits for the CPU beside a connection its cell sends on without pause).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a control kernel with a socket device
- **THEN** the results contain the four
