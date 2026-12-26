# isolation

## MODIFIED Requirements

### Requirement: Captured output leaves the kernel memory
The captured output of all cells together SHALL leave the kernel at least
a quarter of the memory it keeps for itself, and what a cell prints past
its first 4 KiB at least half of it. Output past these bounds is not
captured but counted; the cell's call succeeds as if it were captured. Memory that a report to
the balloon device holds SHALL be waited for, as for a cell's frame, before
output is given up.

#### Scenario: Loud cells with no memory left
- **WHEN** a cell takes all the memory it can, and 24 others print 1 MiB each and stay
- **THEN** the kernel can still take 2 MiB for its own tables, and all that a cell that prints little after them printed is captured

#### Scenario: A cell prints while blocks are under report
- **WHEN** a cell prints while a report of free blocks holds the memory its capture needs
- **THEN** what it printed is captured once blocks are back

#### Scenario: More than the kernel keeps
- **WHEN** a cell prints 64 KiB more than the 1 MiB the kernel keeps of it, and its output is then taken
- **THEN** what is taken says how many bytes are missing, and the next take says none
