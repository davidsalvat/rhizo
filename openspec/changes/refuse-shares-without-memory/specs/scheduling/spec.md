## ADDED Requirements

### Requirement: Shares never outgrow the kernel's memory
The memory the scheduler needs for a cell that enters, is placed, moves or
is promoted SHALL be taken before anything changes, and the operation
refused for lack of memory when cells may not take that much. Queueing a
live cell SHALL need no memory.

#### Scenario: A move and a promotion without memory
- **WHEN** in a tree of 20,000 cells with no memory free a cell moves one of its children, then promotes it
- **THEN** both requests are refused with `ENOMEM`

### Requirement: An end without memory for the shares
When a cell ends without memory for the shares of the cells that stay, those
SHALL keep the shares they had, a promoted cell within the domain it left
and every CPU cap it was under. The kernel SHALL try again at least every
100 ms, with no further change of the tree, until it finds the memory.

#### Scenario: A parent ends without memory
- **WHEN** in a tree of 20,000 cells with no memory free the parent of a cell to be promoted ends, while another domain has children
- **THEN** the promoted cell stays in its old domain's part of the CPU, and is charged in its own domain once memory is free
