## ADDED Requirements

### Requirement: Shares never outgrow the kernel's memory
The memory the scheduler needs for a cell that enters, is placed, moves or
is promoted SHALL be taken before anything changes, and the operation
refused for lack of memory when cells may not take that much beside what is
set aside for the cell that asks. Queueing a live cell SHALL need no memory.

#### Scenario: A move and a promotion without memory
- **WHEN** in a tree of 10,000 cells with no memory free a cell with nothing left of its memory limit moves one of its children, then promotes it
- **THEN** both requests are refused with `ENOMEM`

#### Scenario: A reserved parent beside a full machine
- **WHEN** the same cell has memory of its limit left
- **THEN** both requests succeed

### Requirement: An end without memory for the shares
When a cell ends without memory for the shares of the cells that stay, those
SHALL keep the shares they had, a promoted cell within the domain it left
and every CPU cap it was under. The kernel SHALL try again at every end
and, with no further change of the tree, at least every second until it finds
the memory, and SHALL NOT wake for it afterwards.

#### Scenario: A parent ends without memory
- **WHEN** in a tree of 10,000 cells with no memory free the parent of a cell to be promoted ends, while another domain has children
- **THEN** the promoted cell stays in its old domain's part of the CPU, and is charged in its own domain once memory is free
