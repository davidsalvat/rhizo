## ADDED Requirements

### Requirement: Parking metrics
`cargo xtask bench` SHALL report:

- `cell.parked_bytes`: the memory each of 1000 parked idle forks costs,
  deterministic;
- `cell.unpark_us` per VMM: a parked idle fork woken by the host, until
  it runs;
- `density.oom_parked_cells` per VMM: the idle cells memory holds with
  parking under pressure, higher is better.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel and the server workload
- **THEN** the results contain `cell.parked_bytes`, `cell.unpark_us` and `density.oom_parked_cells`

#### Scenario: Targets
- **WHEN** the metrics are measured on either architecture
- **THEN** `cell.parked_bytes` is at most 7,168, `cell.unpark_us` on `qemu-microvm` is at most 5 µs, and `density.oom_parked_cells` is at least three times `density.oom_cells` of the same run

### Requirement: Memory returned to the host
`cargo xtask bench` SHALL report `density.returned_bytes` per VMM that
offers page reporting: the drop in the VMM process's proportional set
size from while 1,000 idle forks are live to once they have ended and
their frames were reported, every free block reported before they were
forked; and `cell.report_insns`, the instructions a report of 8 blocks
takes without the device.

#### Scenario: Memory given back
- **WHEN** the metric is measured with KVM
- **THEN** `density.returned_bytes` is at least 90 % of the memory the forks touched
