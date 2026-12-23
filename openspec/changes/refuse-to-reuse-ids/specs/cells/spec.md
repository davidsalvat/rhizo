## ADDED Requirements

### Requirement: Identifiers are never used twice
The kernel SHALL NOT give a cell or a domain an identifier that another one
had since the kernel started. When none is left it SHALL refuse to make or
move cells, as when memory runs out, and SHALL still let the live ones run
and end, promoting the children of those that end where asked.

#### Scenario: No identifier left
- **WHEN** the last identifier for a cell was given, and the host spawns, forks, resumes and moves cells
- **THEN** each is refused, and a parent that ends still promotes its children, each to a domain with an identifier of its own
