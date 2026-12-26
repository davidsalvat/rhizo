## MODIFIED Requirements

### Requirement: CPU time quota per cell
The host, or a cell's parent within its own budget, SHALL be able to set
how much CPU time a cell may use, its system calls included, counted from
when the quota is set and across suspend and resume. A slice SHALL count
from when a CPU took the cell, and from the end of the slice before it on
that CPU if that one was counted, at most 20 us earlier. A cell past its
quota SHALL be ended at the end of the time slice that used it up, with a
report in its output.

#### Scenario: Spinning past its quota
- **WHEN** a cell with a 30 ms CPU quota spins forever next to another cell
- **THEN** it ends with `cell N killed: CPU time quota used up` and the other cell runs to its end

#### Scenario: Slices as short as they come
- **WHEN** a cell with a CPU quota ignores `SIGALRM`, asks for it every microsecond and waits in `pause`
- **THEN** its quota counts at least 80 % of the CPU time charged to its domain

#### Scenario: Beside slices as short as they come
- **WHEN** a cell with a CPU quota runs in turns with such a cell, and the host works for a millisecond before each slice
- **THEN** each of its slices counts at most 20 us more than it lasted
