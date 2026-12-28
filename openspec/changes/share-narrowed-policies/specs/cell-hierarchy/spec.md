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

### Requirement: A subtree is narrowed from its leaves up
A cell whose policies are within the new ones already SHALL keep them and need
no memory. While cells hold all the memory they may take, a request that makes
more than some fifty different policies MAY be refused with a memory error;
asked a cell at a time, children before parents, the same narrowing SHALL
pass.

#### Scenario: A crowd cut on a full machine
- **WHEN** a cell above 64 children, each with an egress of its own, is to lose its egress while cells hold all the memory they may take
- **THEN** the request reports the memory error, and the same narrowing asked for each child and then for the cell passes

### Requirement: A narrowed policy is shared
Cells of a subtree that share their policies SHALL share the narrowed ones
after a change of the policies above them or a move, each with what it would
have if it were narrowed alone.

#### Scenario: Copies moved together
- **WHEN** a cell with many copies as children is moved below a cell with a narrower egress
- **THEN** each copy has the narrower egress, and they share one policy
