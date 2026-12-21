## ADDED Requirements

### Requirement: CPU profile in snapshots
A snapshot SHALL record its cell's CPU profile and the feature words the
cell was allowed to see (format version 18), resolved against the host
that took it. Resuming or loading a snapshot SHALL fail, naming the
profile and the features missing, when the host lacks a recorded
feature or cannot hide what the profile hides; no cell SHALL be made,
and the cell SHALL never run with fewer features than it saw. A resumed
or loaded cell SHALL keep its profile.

#### Scenario: Loaded on a host that lacks a feature
- **WHEN** a snapshot whose recorded features include one this CPU lacks is loaded
- **THEN** the load fails with `cpu profile <name> needs <features>, which this CPU lacks` and nothing is left behind

#### Scenario: Profile across suspend, fork and templates
- **WHEN** a `baseline` cell is suspended and resumed, forked, or frozen into a template that is copied
- **THEN** every resulting cell has the `baseline` profile and sees the same features

#### Scenario: A version-17 file
- **WHEN** a snapshot file of version 17 is upgraded and loaded
- **THEN** it records the `host` profile with its features unrecorded, loads on any host as before, and its next snapshot records the features of the host it runs on
