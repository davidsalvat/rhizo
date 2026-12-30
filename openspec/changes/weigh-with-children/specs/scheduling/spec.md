# Scheduling delta

## ADDED Requirements

### Requirement: Cells share by weight from the first child on
Cells SHALL share the CPUs by weight while any cell has a child, whoever asked
for the child and however it was made. A child whose shares find no memory SHALL
be refused, the tree and the way cells share unchanged.

#### Scenario: Children a cell asks for
- **WHEN** a cell asks for two busy children, as copies, from a program, from a template or as modules, or for eight copies, beside as many busy roots as fill the CPUs
- **THEN** the cell and its children together are charged one root's part, within 20 %

#### Scenario: A first child without memory
- **WHEN** a cell asks for its first child in a large tree with no memory for the shares
- **THEN** it is refused, the tree is as it was and cells go on round robin; asked again with memory, the child is made

### Requirement: Round robin comes back after a while
Cells SHALL share round robin again only once nothing has needed weights for a
while, measured by the clock the scheduler is passed, and SHALL NOT because a
cell ended.

#### Scenario: Children that come and go
- **WHEN** a cell asks for a child and lets it end, a thousand times
- **THEN** the scheduler learns the whole tree once

#### Scenario: Nothing needs weights any more
- **WHEN** the last child ended and the while went by
- **THEN** cells share round robin
