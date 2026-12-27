## MODIFIED Requirements

### Requirement: Supported architectures
Rhizo SHALL support x86_64. `cargo xtask` commands SHALL default to x86_64 and
SHALL still accept `--arch aarch64`, whose kernel is frozen.

#### Scenario: Default architecture
- **WHEN** a developer runs `cargo xtask run` without `--arch`
- **THEN** the x86_64 kernel is built and booted

#### Scenario: Second architecture
- **WHEN** a developer runs `cargo xtask --arch x86_64 test`
- **THEN** the x86_64 kernel is built and every test step runs against it, as without `--arch`

## ADDED Requirements

### Requirement: AArch64 is frozen
The AArch64 code SHALL stay in the tree and SHALL NOT be required to build, to
pass a test or to follow a change of shared code. Wherever a requirement of
any spec names AArch64 or both architectures, it SHALL bind x86_64 alone while
this requirement stands.

#### Scenario: Shared change
- **WHEN** a change of shared kernel code needs a new `arch` hook
- **THEN** it is written for x86_64, and the change is complete without one for AArch64

#### Scenario: Pull request
- **WHEN** a pull request that changes code is to be merged
- **THEN** CI has run `cargo xtask ci` for x86_64, alone or joined with others, and no job for AArch64

## REMOVED Requirements

### Requirement: Both architectures pass every spec
**Reason**: AArch64 is frozen.
**Migration**: "AArch64 is frozen" says what CI runs.
