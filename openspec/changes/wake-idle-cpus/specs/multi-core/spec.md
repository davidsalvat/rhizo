## ADDED Requirements

### Requirement: Runnable cells reach idle CPUs
During a host run, a CPU that takes a cell and leaves another runnable that
an idle CPU may run SHALL wake one idle CPU for it. It SHALL NOT wake more
than one, as the CPU it wakes does the same when it takes a cell.

#### Scenario: Cells due together
- **WHEN** three cells sleep until the same moment on 4 vCPUs that idle, and each then runs for 8 ms
- **THEN** they all start before the first of them stops
