# Delta: control-plane

## ADDED Requirements

### Requirement: Cells without limits under `rhizo up`
`rhizo up` SHALL turn on the rule for cells without a memory limit
(`cell-hierarchy`). With `--unlimited` it SHALL leave it off, SHALL print
that one cell can take all the memory, and SHALL record that in the audit
log. `rhizo ps --tree` SHALL show the rule on each cell without a memory
limit, marked as a default.

#### Scenario: Shown as a default
- **WHEN** a cell runs without `--mem` and another with `--mem 32M`
- **THEN** `rhizo ps --tree` marks the memory of the first as a default and shows `32M` for the second

#### Scenario: No rule, said aloud
- **WHEN** `rhizo up --unlimited` runs
- **THEN** it prints that one cell can take all the memory, and the audit log has a record of it

### Requirement: A cell ended for want of memory says so
When a cell ends because it was refused memory, the audit record of its end
SHALL say whether the rule, a full machine or the cell's own limit refused
it. `rhizo run` SHALL print that with the option that gives the cell memory
of its own, or more of it, `--mem`.

#### Scenario: Ended by the rule
- **WHEN** a cell without `--mem` ends because the rule refused it a page
- **THEN** `rhizo run` says so and names `--mem`

#### Scenario: Ended by its own limit
- **WHEN** a cell with `--mem` ends because a page it needs is past that limit
- **THEN** `rhizo run` gives the limit and names a larger `--mem`
