## ADDED Requirements

### Requirement: Two commits timed in pairs
A workflow started by hand SHALL time two commits in turns on the same
machines: the whole benchmark of both, and the cells' figures of both with
every function aligned to 64 bytes. It SHALL take only whole commit
identifiers, hold no secret, and read and write no baseline. A loss SHALL be
put down to where functions lie only when the aligned pair of that change does
not show it.

#### Scenario: A step that is place
- **WHEN** a commit changes a figure as built and not with aligned functions
- **THEN** the results hold both pairs, and the pull request names the run

#### Scenario: Not a commit
- **WHEN** an input is not 40 hexadecimal digits
- **THEN** every job fails before it checks anything out
