## ADDED Requirements

### Requirement: The lowest addresses hold nothing
No cell SHALL have memory below 64 KiB: not through a system call, an
executable, an interpreter or a snapshot.

#### Scenario: Calls
- **WHEN** a cell asks for anonymous memory, a file or a reservation below 64 KiB with `MAP_FIXED`, or changes the protection of addresses there
- **THEN** nothing is mapped there

#### Scenario: An executable linked there
- **WHEN** a cell is started from an executable with a segment below 64 KiB
- **THEN** it is not started

#### Scenario: A snapshot whose next mapping would land there
- **WHEN** a snapshot whose heap starts at address 0, or whose next mapping would, is loaded
- **THEN** it is refused with a format error, and no cell exists

## MODIFIED Requirements

### Requirement: No descriptor table in a cell's memory
On x86_64 no CPU that runs cells SHALL read a descriptor from memory a cell
can map, whether or not it has SMAP: its GDT, IDT and TSS SHALL be the
kernel's, and it SHALL have no local descriptor table.

#### Scenario: A segment of the cell's own
- **WHEN** cells on every CPU, without SMAP and SMEP, ask for memory at 0x1000 and load in FS or GS the segment described there through the local descriptor table
- **THEN** the memory is refused, and every one of them ends as for any fault
