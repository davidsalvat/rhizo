## ADDED Requirements

### Requirement: One VMM of an unknown runner class far slower than every known one
For a run whose class has no baselines, the gate SHALL fail each gated
timing key (one metric on one VMM) whose value is more than 6 times the
slowest value any known class holds for that key (the default's or a
class's, inverted where higher is better), naming the key.

#### Scenario: One VMM far slower
- **WHEN** a run of an unknown class takes `cell.snapshot_export_us` 14 times the slowest known class's value on Firecracker and about the same on the other VMMs
- **THEN** the gate fails naming `cell.snapshot_export_us/rhizo/firecracker`

#### Scenario: One VMM somewhat slower
- **WHEN** a run of an unknown class takes `cell.fork_us` 6 times the slowest known class's value on one VMM, or less
- **THEN** the gate does not fail on that key
