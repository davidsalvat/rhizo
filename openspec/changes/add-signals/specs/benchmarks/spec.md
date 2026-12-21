# Spec Delta

## ADDED Requirements

### Requirement: Signal metrics
`cargo xtask bench` SHALL report `signal.raise_us` (a raised signal to
its handler's return), `signal.rtt_us` (two cells signalling each other
through their handlers, per round trip) and `signal.alarm_late_us` (how
late `SIGALRM` arrives after a 1 ms timer), as robust cell figures, and
signals SHALL add no instruction to the return to a cell after a system
call.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel
- **THEN** the results contain the three metrics

#### Scenario: System calls unchanged
- **WHEN** the instruction counts of a kernel with signals are compared with the baseline before this change
- **THEN** `cell.syscall_ns` and every gated instruction count are within their thresholds
