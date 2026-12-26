## MODIFIED Requirements

### Requirement: Host operations do not pause other cells
A host operation made from a run's stop condition SHALL NOT stop a cell it
does not act on: on a machine with CPUs to spare, such a cell SHALL keep
running through the operation, and one whose sleep ends while the host
works SHALL run, whichever CPU's timer was to wake it. An operation that only
reads a cell waiting for a CPU SHALL NOT move it to another one.

#### Scenario: A cell counting through forks and snapshots
- **WHEN** on 4 vCPUs `progress` counts while, in five batches of at least 50 ms each, the host forks a spinning cell, kills the child, and suspends and resumes the spinner, from the run's stop condition
- **THEN** the count read from `progress`'s memory, without stopping it, grows during every batch

#### Scenario: A cell sleeping while the host works
- **WHEN** on 4 vCPUs, from the run's stop condition, the host writes a file of a cell that sleeps 1 ms at a time and then works on, the boot CPU's timer covering the cell's deadline or no CPU's
- **THEN** the cell finds the file and ends while the host still works

#### Scenario: A computing cell read at each pass
- **WHEN** on 4 vCPUs the run's stop condition reads the output of a cell that computes at each pass, for up to ten times 50 passes
- **THEN** in one of those times CPUs leave their waits fewer than 25 times: the cell stays on the boot CPU
