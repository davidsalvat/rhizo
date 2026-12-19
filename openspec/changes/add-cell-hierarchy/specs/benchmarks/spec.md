# Spec Delta

## MODIFIED Requirements

### Requirement: Network metrics
`cargo xtask bench` SHALL report `cell.pipe_rtt_ns`, the time for a cell to
write one byte into a pipe and read it back, `cell.loopback_rtt_us`, the
round-trip time of a 64-byte message over TCP on 127.0.0.1 between two
threads of one cell (cells no longer share a loopback network), and
`cell.tcp_resume_us`, the time to resume such a cell suspended with an
established loopback connection until it has made one more 64-byte round
trip over it and exited, as robust cell figures.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel where the counter frequency is known
- **THEN** the results contain `cell.pipe_rtt_ns`, `cell.loopback_rtt_us` and `cell.tcp_resume_us`

### Requirement: Server workload
`cargo xtask bench` SHALL run a server workload on every VMM: up to 10,000
cells forked from `worker` templates in a fixed mix (computing, file I/O,
pairs of cells joined by a channel from the host), each running one
operation per period, while the host suspends and resumes one worker and
forks one at a constant rate. Fewer cells than the target SHALL be made
only when memory or the kernel's tables run short, with that reason in
the output. Every worker SHALL end with status 0.

#### Scenario: Ten thousand cells
- **WHEN** `cargo xtask bench --workload server` runs on QEMU `microvm` with 1 GiB of memory
- **THEN** 10,000 workers run and each exits with 0

#### Scenario: A worker fails
- **WHEN** a worker ends with a status other than 0 or a fault
- **THEN** the run fails and names the worker and what it printed

## ADDED Requirements

### Requirement: Containment metrics
`cargo xtask bench` SHALL report `net.egress_check_insns` (one egress
check against 16 rules), `net.tcp_rtt_us` with such a policy next to the
figure without (`net.tcp_rtt_rules_us`), `covert.cpu_bps` (a
CPU-contention channel between two domains on one CPU) and
`covert.cpu_sets_bps` (the same with an exclusive CPU set each), reported
and never gated, and `cell.parallel_us` with exclusive CPU sets next to
the figure without (`cell.parallel_sets_us`).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel with 4 vCPUs
- **THEN** the results contain `net.egress_check_insns`, `covert.cpu_bps`, `covert.cpu_sets_bps` and `cell.parallel_sets_us`, and the gated metrics of system calls, switches, forks and loopback are within their thresholds

### Requirement: Fairness metrics
`cargo xtask bench` SHALL report `sched.domain_share_pct`, the CPU share
of a domain of one spinning cell next to a domain of 16 on one CPU with
equal weights, reported and not gated, while `cell.switch_ns`,
`cell.parallel_us` and `cell.scaling_pct` with one domain stay within
their thresholds.

#### Scenario: Metric present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel
- **THEN** the results contain `sched.domain_share_pct`, and the gated switch and parallel metrics pass

### Requirement: Channel metrics
`cargo xtask bench` SHALL report `cell.channel_rtt_us` (two cells
exchanging a 64-byte message over a channel, per round trip),
`cell.handle_pass_us` (a handle sent and received) and `cell.revoke_us`
(revoking a grant with 100 derived), as robust cell figures.

#### Scenario: Channel between cells
- **WHEN** the channel metrics are measured
- **THEN** `cell.channel_rtt_us` is reported and is not above the last two-cell `cell.loopback_rtt_us` of the baseline before this change

### Requirement: View and child metrics
`cargo xtask bench` SHALL report `cell.view_grant_us` (a snapshot view of
a 16 MiB tree), `cell.view_read_us` (1 MiB read through a live view,
against the cell's own files), `cell.grant_us` (a grant with its exposure
check in a domain of 64 cells) and `cell.child_spawn_us` (a cell forking a
child through its kernel endpoint, to the child's exit).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel
- **THEN** the results contain the four metrics
