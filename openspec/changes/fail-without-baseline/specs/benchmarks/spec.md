## ADDED Requirements

### Requirement: A check has something to compare
`cargo xtask bench --check` SHALL fail when the environment it names stores no
baseline of any figure of the run, and SHALL say which environment to name.

#### Scenario: No environment named
- **WHEN** `cargo xtask bench --icount-only --check` runs without `--env`
- **THEN** it exits with a non-zero status and names `--env ci`

#### Scenario: Another architecture's environment
- **WHEN** results of x86_64 are checked with `--env ci-arm`
- **THEN** it exits with a non-zero status
