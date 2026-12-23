## ADDED Requirements

### Requirement: Writes part way through
A snapshot SHALL hold, for each thread, how many bytes the write it makes
again has already written. A kernel that does not know the field SHALL
refuse the snapshot by its version.

#### Scenario: Snapshot from the version before
- **WHEN** a snapshot of the version before is upgraded and resumed
- **THEN** every thread goes on as it would have, with no write part way through
