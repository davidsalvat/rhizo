## ADDED Requirements

### Requirement: No descriptor table in a cell's memory
On x86_64 no CPU that runs cells SHALL read a descriptor from memory a cell
can map, whether or not it has SMAP: its GDT, IDT and TSS SHALL be the
kernel's, and it SHALL have no local descriptor table.

#### Scenario: A segment of the cell's own
- **WHEN** cells on every CPU, without SMAP and SMEP, map memory at 0x1000, write a segment descriptor there and load it in FS or GS through the local descriptor table
- **THEN** every one of them ends as for any fault
