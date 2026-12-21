## ADDED Requirements

### Requirement: Network budget metrics
`cargo xtask bench` SHALL report `net.budget_check_insns` (10,000
charges of a budgeted bucket, counted under `-icount` only) and
`net.tcp_rtt_us` with a budget that never binds next to the figure
without (`net.tcp_rtt_budget_us`), while the gated counts of switches,
system calls, loopback, egress checks, suspend and resume stay within
their thresholds.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on both architectures
- **THEN** the results contain `net.budget_check_insns` and `net.tcp_rtt_budget_us`, and `cell.switch_insns`, `cell.syscall_insns`, `cell.loopback_rtt_insns`, `net.egress_check_insns`, `cell.suspend_insns` and `cell.resume_insns` are within their thresholds
