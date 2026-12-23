## ADDED Requirements

### Requirement: Module CPU time is spent
The CPU time a module child used, itself or through cells below it, SHALL
be gone for good, once it ends, from the module budget it was carved from
and from the CPU time limits of the cells above it. The rest of its limits
SHALL come back, and what each cell above may use itself SHALL not change.
Time a module child used past its limit SHALL be spent too, as far as the
module budget reaches. While the module budget has a bound on CPU time, an
add that makes a cell with none SHALL be refused with `EDQUOT`. The module
budget shown to the operator SHALL be what is not yet spent.

#### Scenario: A module added over and over
- **WHEN** an agent whose module budget holds a finite CPU time adds a module that spins, ends it and adds it again, over and over
- **THEN** the CPU time each used is gone from its module budget and from the limits of the cells above it, the agent keeps what it may use itself, and an add that no longer fits is refused with `EDQUOT`

#### Scenario: Always one slice too many
- **WHEN** an agent adds a module with the least CPU time over and over, and each ends only at the end of a slice, past its limit
- **THEN** each costs the module budget all it used, and the adds are refused once nothing is left

#### Scenario: What is left of the budget travels
- **WHEN** an agent that spent part of its module budget is copied, or saved and loaded with the same policy above it
- **THEN** the copy and the loaded agent may use for modules what was left, and no more

#### Scenario: The host moves a module
- **WHEN** the host moves a module child that used CPU time under another cell, where it ends
- **THEN** its former parent's module budget has its whole reservation back, and its new parent's limit pays for all it used, as with an ordinary child
