## ADDED Requirements

### Requirement: Module CPU time is spent
The CPU time a module child used, itself or through cells below it, SHALL
be gone for good, once it ends, from the module budget it was carved from
and from the CPU time limits of the cells above it. The rest of its limits
SHALL come back, and what each cell above may use itself SHALL not change.

#### Scenario: A module added over and over
- **WHEN** an agent whose module budget holds a finite CPU time adds a module that spins, ends it and adds it again, over and over
- **THEN** the CPU time each used is gone from its module budget and from the limits of the cells above it, the agent keeps what it may use itself, and an add that no longer fits is refused with `EDQUOT`

#### Scenario: What is left of the budget travels
- **WHEN** an agent that spent part of its module budget is copied, or saved and loaded with the same policy above it
- **THEN** the copy and the loaded agent may use for modules what was left, and no more
