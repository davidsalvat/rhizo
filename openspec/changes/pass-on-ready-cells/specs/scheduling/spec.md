# Delta: scheduling

## MODIFIED Requirements

### Requirement: Cells on every CPU
A host run SHALL run its cells on every CPU online, a cell's threads on
one or more CPUs at a time, each CPU for a slice. Each CPU SHALL be
preempted by its own timer. A run SHALL end only after every CPU has given
back every cell, so that between runs no thread of any cell runs anywhere.
Cells that a host operation made runnable during a run, and any cell that is
ready while the boot CPU answers cells' requests, SHALL be taken by an idle
CPU, if one is idle, without waiting for the boot CPU.

#### Scenario: CPU-bound cells
- **WHEN** two CPU-bound cells per CPU run on 4 vCPUs
- **THEN** they all finish, and between them they ran on all 4 CPUs

#### Scenario: Busy CPUs
- **WHEN** more cells spin for ever than there are CPUs, next to a cell that prints and exits
- **THEN** that cell completes while the spinners keep running

#### Scenario: A cell ready while requests are answered
- **WHEN** a cell of another domain is ready as the boot CPU begins to answer a request, and another CPU idles
- **THEN** it runs before the work for that request ends
