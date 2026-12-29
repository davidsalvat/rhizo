## MODIFIED Requirements

### Requirement: Workload breakdowns
`cargo xtask bench` SHALL run a `profile` kernel on every available VMM and
publish `breakdown.<workload>.<part>_us` for the cell benchmark loop
(`cell_loop`), a fork writing every page of 50 MiB (`fork_touch`), the
CPython cold start (`cpython_cold`, where CPython is built) and sixteen
CPU-bound cells on four CPUs (`parallel`). Breakdown metrics SHALL NOT be
gated. The kernel SHALL read every page of its own image before each
breakdown, so that no part holds the host's first mapping of one.

#### Scenario: CPython cold start
- **WHEN** `cargo xtask bench` runs where CPython is built
- **THEN** the results hold `breakdown.cpython_cold.<part>_us` for every part, `total` included

#### Scenario: Two kernels with other pages in use
- **WHEN** two kernels that differ only in where their code and data lie are broken down on one machine
- **THEN** neither's parts hold the time the host takes to map a page of the kernel's image
