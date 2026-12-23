## ADDED Requirements

### Requirement: Captured output leaves the kernel memory
The captured output of all cells together SHALL leave the kernel at least
a quarter of the memory it keeps for itself, and what a cell prints past
its first 4 KiB at least half of it. Output past these bounds is not
captured; the cell's call succeeds as if it were.

#### Scenario: Loud cells with no memory left
- **WHEN** a cell takes all the memory it can, and 24 others print 1 MiB each and stay
- **THEN** the kernel can still take 2 MiB for its own tables, and all that a cell that prints little after them printed is captured
