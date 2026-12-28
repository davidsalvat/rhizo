## ADDED Requirements

### Requirement: Policies are narrowed within memory
A request that narrows the policies of a subtree, or moves it below a cell
with narrower ones, SHALL set aside the memory of each step before it takes
it. Without that memory the request SHALL be refused with a memory error,
with every cell of the subtree in its place and under the policies it had,
and nothing left set aside.

#### Scenario: A subtree narrowed without memory
- **WHEN** a cell narrows the egress of a child that has children, and the memory for their new policies is not there
- **THEN** the request reports the memory error, and the child and its children keep the egress they had

#### Scenario: The same request once there is memory
- **WHEN** memory is free again and the cell asks for the same
- **THEN** the child and its children have the narrower egress
