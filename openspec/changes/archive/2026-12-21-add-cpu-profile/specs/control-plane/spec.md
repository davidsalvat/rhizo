## ADDED Requirements

### Requirement: CPU profile at run
`rhizo run --cpu-profile host|baseline` SHALL start the cell with that
CPU profile (default `host`), carried as an optional trailing field of
`run` in control protocol version 6 that takes no byte when it is
`host`. Encoding a `run` with another profile in version 5 SHALL fail
with a version error. A profile the kernel cannot keep SHALL be refused
with the reason, and no cell made.

#### Scenario: Run with the baseline profile
- **WHEN** `rhizo run --cpu-profile baseline hello` runs on a host that can keep it
- **THEN** the cell runs with the `baseline` profile and prints as without it

#### Scenario: Older protocol
- **WHEN** a `run` with the `baseline` profile is encoded for protocol version 5
- **THEN** encoding fails with a version error, and a `run` with the `host` profile has the bytes it had before

### Requirement: CPU profile refusals at resume and load
`resume` and `load` of a snapshot whose CPU profile the host cannot keep
SHALL be refused with the profile and the missing features, using the
existing `Failed` and `BadSnapshot` errors with their message.

#### Scenario: Load refused
- **WHEN** `rhizo load` is given a file whose recorded CPU features this host lacks
- **THEN** it fails, saying `cpu profile` with the profile name and the features missing
