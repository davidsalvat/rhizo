# control-plane

## ADDED Requirements

### Requirement: What each cell uses
`rhizo stats` SHALL show, after the VM's summary, a row for each running or
suspended cell: its CPU time and since when it is counted, the memory its
quota counts and its limit, what its files take of it, its sockets and
descriptors and their limits, and its open model sessions with the tokens in
their contexts. `rhizo stats <id>` SHALL show that cell alone. A figure the
kernel does not know SHALL be shown as unknown, never as zero.

#### Scenario: A busy cell among idle ones
- **WHEN** one of ten cells spins and the operator runs `rhizo stats` twice, a second apart
- **THEN** the first shows the CPU time of all ten as `counting`, and the second a time for each, the spinning cell's the largest

#### Scenario: Suspended and resumed
- **WHEN** a counted cell is suspended, asked about, resumed and asked about
- **THEN** its CPU time never falls, and while it is suspended its sockets and descriptors are shown as unknown

#### Scenario: A cell that ended
- **WHEN** the operator runs `rhizo stats 5` and cell 5 ended
- **THEN** it fails and says so

### Requirement: Use for programs
`rhizo stats --json` SHALL print one JSON object per line, the VM first and
then one per cell, with bytes and nanoseconds as integers and `null` for what
is unknown.

#### Scenario: A hostile label
- **WHEN** a cell's image name holds a quote, a newline and an escape character
- **THEN** each line is still one valid JSON object

### Requirement: Questions of use change nothing
Asking for use SHALL wake no cell and SHALL NOT be audited; it SHALL be
answered in parts as lists are, and no part SHALL go on to another cell after
5 ms. A scoped client SHALL get the cells of its
subtree only, and a question about another SHALL be refused and audited.

#### Scenario: Asked every second
- **WHEN** a program asks for the use of all cells every second for a minute, among them a parked one
- **THEN** the audit log has no record of it, and the parked cell is still parked

#### Scenario: Cells in long system calls
- **WHEN** the operator asks for the use of all cells while cells on every other CPU make long system calls without end
- **THEN** each part ends with the first row done 5 ms or more after it began, and every cell that lived through the listing is shown once

#### Scenario: Asked again after an hour
- **WHEN** the operator runs `rhizo stats` twice, an hour apart, and nobody asks between them
- **THEN** the second shows the CPU time as `counting`, not a time that leaves out most of the hour

#### Scenario: Outside the scope
- **WHEN** a client scoped to cell 3 asks for the use of cell 9 of another domain
- **THEN** it is refused, and the audit log shows the refusal

#### Scenario: An older kernel
- **WHEN** `rhizo stats` meets a kernel of the version before
- **THEN** it prints the summary and says that the table needs a newer kernel
