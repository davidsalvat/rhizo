## ADDED Requirements

### Requirement: Shares never outgrow the kernel's memory
The memory the scheduler needs for a cell that enters, is placed, moves or
is promoted SHALL be taken before anything changes, and the operation
refused for lack of memory when cells may not take that much. For a cell with
memory left of its limit the kernel SHALL give its own reserve, down to a
quarter of it, for the tables it keeps, so its limit still holds in full
afterwards. Queueing a live cell SHALL need no memory.

#### Scenario: A move and a promotion without memory
- **WHEN** in a tree of 2,000 cells with no memory free a cell with nothing left of its memory limit moves one of its children, then promotes it
- **THEN** both requests are refused with `ENOMEM`

#### Scenario: A reserved parent beside a full machine
- **WHEN** the same cell has memory of its limit left
- **THEN** both requests succeed, and a cell that promoted a child so can still take all its limit leaves it

#### Scenario: Loud cells beside a full machine
- **WHEN** other cells have printed until the kernel keeps no more of it, on a full machine, and a cell with memory of its limit left moves a child and promotes it
- **THEN** both requests succeed

### Requirement: What the scheduler's tables take of the reserve
What the tables hold SHALL follow the most cells there have been at once, not
how often cells ask, and memory cells give back SHALL fill the reserve before
cells may take any. While the reserve is that low, a change that needs a table
to grow is refused to every cell.

#### Scenario: Many cells beside a full machine
- **WHEN** a cell with memory of its limit left promotes a child on a full VM of 192 MiB, with 1 or 4 CPUs
- **THEN** it is made a root with 24,000 entries in the tree, and refused with `ENOMEM` with 32,000 (as measured on that VM, not a promise for others)

### Requirement: An end without memory for the shares
When a cell ends without memory for the shares of the cells that stay, those
SHALL keep the shares they had, a promoted cell within the domain it left
and every CPU cap it was under. The kernel SHALL try again at every other end,
and 100 ms after the first try, then after twice as long each time up to 1 s,
until it finds the memory, and SHALL NOT wake for it afterwards.

#### Scenario: A parent ends without memory
- **WHEN** in a tree of 2,000 cells with no memory free the parent of a cell to be promoted ends, while another domain has children
- **THEN** the promoted cell stays in its old domain's part of the CPU, and is charged in its own domain once memory is free, also when it runs on no CPU but others than the boot one
