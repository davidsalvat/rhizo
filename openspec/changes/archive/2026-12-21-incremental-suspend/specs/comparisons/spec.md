## ADDED Requirements

### Requirement: Rhizo's diff snapshot in the comparison
`cargo xtask compare` SHALL report for Rhizo the figures it reports for
Firecracker's diff snapshot, taken the same way: the agent suspended,
resumed, sent one request and suspended again; the time of that second
suspend (`suspend_diff_us`) and its diff size (`diff_bytes`: its heap
bytes plus the bytes of the pages it copied). Rhizo's `snapshot_bytes`
SHALL count the bytes a snapshot holds, heap and frames.

#### Scenario: Diff row filled on both sides
- **WHEN** `cargo xtask compare` runs on a runner where Firecracker takes diff snapshots
- **THEN** `compare-results.json` contains `compare.<MiB>mib.suspend_diff_us` and `compare.<MiB>mib.diff_bytes` for guest `rhizo` and for guest `linux`, and the table shows both columns of the diff rows
