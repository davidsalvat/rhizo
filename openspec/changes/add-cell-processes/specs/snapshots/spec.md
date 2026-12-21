# Spec Delta

## ADDED Requirements

### Requirement: Processes in snapshots
A snapshot (format version 22) SHALL hold a cell's `procs` flag, budget
mode, process group, session, exit signal, ended children and the
family objects its descriptors refer to, the family root's holding the
shared descriptions and pipes once. A snapshot of the version before it
(21) SHALL upgrade to one with no process state. A pending fork or `execve` SHALL never be
recorded.

#### Scenario: A family saved and loaded
- **WHEN** a shell family with a pipeline waiting on a full pipe is saved with `rhizo save --tree` and loaded in another VM
- **THEN** the pipeline completes with the output it gives without the save

#### Scenario: A version-21 file
- **WHEN** a snapshot file saved by a version-21 kernel is upgraded and loaded
- **THEN** the cell resumes without `procs`, in mode `reserved`, with no process state
