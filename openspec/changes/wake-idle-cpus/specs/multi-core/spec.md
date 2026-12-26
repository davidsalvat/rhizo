## ADDED Requirements

### Requirement: Cells due together reach idle CPUs
During a host run without exclusive CPU sets, a CPU that takes a cell after
its look at the sleeping cells made several runnable SHALL wake one idle CPU,
while there are any, for each of them beyond the first.

#### Scenario: Cells due together
- **WHEN** three cells sleep until the same moment on 4 vCPUs that idle, and each then runs for 8 ms
- **THEN** they all start before the first of them stops
