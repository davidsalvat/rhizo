## ADDED Requirements

### Requirement: Copy-on-write of a 2 MiB page metric
`cargo xtask bench` SHALL report `cell.large_write_bytes`, deterministic:
the memory a copy of a template holding 8 MiB in 2 MiB pages takes from
its spawn until it has written one byte of them.

#### Scenario: Metric present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel on a VMM where the counter frequency is known
- **THEN** the results contain `cell.large_write_bytes`, below 64 KiB
