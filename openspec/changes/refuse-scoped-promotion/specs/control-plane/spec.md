# Spec Delta

## MODIFIED Requirements

### Requirement: Scoped host access
`rhizo scope N --socket PATH` SHALL serve on PATH requests limited to
`N`'s subtree: the kernel SHALL refuse any whose target is outside it,
that moves a cell out of it, or that widens a policy or a limit. A cell
loaded suspended under a parent in the subtree SHALL count as inside it
before it resumes, and still after a resume whose placement is refused,
which SHALL NOT leave it running outside that parent. A new cell
that would be promoted when its parent ends SHALL count as one moved out.
A cell to which the operator or another cell gave that policy SHALL still
be promoted when a scoped client ends its parent.

#### Scenario: Out of scope
- **WHEN** a client of a socket scoped to cell 3 kills cell 3's child, then asks to kill cell 9 of another domain
- **THEN** the first succeeds and the second is refused, and cell 9 runs on

#### Scenario: A loaded cell before it resumes
- **WHEN** a client of a socket scoped to cell 3 loads a suspended cell under cell 3
- **THEN** it can list, save, resume and kill it, and a client of a socket scoped to another cell is refused each

#### Scenario: A loaded cell whose placement is refused
- **WHEN** a client of a socket scoped to cell 3 loads a cell under cell 3 with more memory than cell 3 may give, and resumes it
- **THEN** the resume is refused, and the same client still lists the cell, suspended, and kills it

#### Scenario: A cell that would leave at its parent's end
- **WHEN** a client scoped to cell 3 asks for a cell under cell 3 with the policy `promote`, by `run`, `load` or `fork`, or forks a running cell that has it
- **THEN** each is refused as denied, and no cell is made

#### Scenario: The operator's promotion
- **WHEN** the operator starts a cell with the policy `promote` in cell 3's subtree, and a client scoped to cell 3 ends its parent
- **THEN** the cell runs on as a root
