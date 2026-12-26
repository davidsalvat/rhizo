## MODIFIED Requirements

### Requirement: Both architectures pass every spec
Every requirement of the kernel specs SHALL hold on both architectures, and CI
SHALL run the full test suite for each before a pull request that changes
code is merged, alone or joined with others, and on main every day.

#### Scenario: Pull request
- **WHEN** a pull request that changes code is to be merged
- **THEN** CI runs `cargo xtask ci` for AArch64 and for x86_64, and both must pass
