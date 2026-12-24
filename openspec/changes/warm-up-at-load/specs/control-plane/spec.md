## ADDED Requirements

### Requirement: Free memory for cells
The free memory the control kernel reports, and `rhizo stats` prints, SHALL
be what cells may still take: the free frames, less the kernel's reserve and
what is set aside for cells with a memory limit.

#### Scenario: Set aside for a cell
- **WHEN** a cell gets a memory limit larger than what it holds
- **THEN** the free memory falls by the difference at once, and not again as the cell takes memory within its limit
