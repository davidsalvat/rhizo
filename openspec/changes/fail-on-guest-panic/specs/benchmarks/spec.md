# benchmarks

## ADDED Requirements

### Requirement: A panic of the guest fails the benchmark
`cargo xtask bench` SHALL fail when the kernel panics or takes an exception it
does not handle in a step that is measured, with and without `--check`. It SHALL
name the step, the place and the message. It SHALL print and write the other
figures as before, and update neither the baseline nor the README.

#### Scenario: Panic without the gate
- **WHEN** the kernel panics in a step and `cargo xtask bench --output r.json` runs
- **THEN** it exits with a code other than 0, names the step and the place of the panic, and `r.json` holds the figures of the other steps

#### Scenario: Panic with the gate
- **WHEN** the same happens with `--check`
- **THEN** it fails for the panic, whether or not the gate finds a metric missing

#### Scenario: Skipped for another reason
- **WHEN** a step is skipped as its VMM is not available
- **THEN** the run succeeds
