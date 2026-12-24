# snapshots

## ADDED Requirements

### Requirement: Pages in the KV range of a file
A cell loaded from bytes SHALL have no page in the address range kept for a
suspended cell's model KV, whatever its file holds there and whether or not
the file holds handles. Those pages SHALL be mapped neither at the load nor
at a later touch, and SHALL NOT count in the memory the load asks for nor in
the cell's.

#### Scenario: A forged page
- **WHEN** a file without handles is changed to hold a page in that range, and is loaded eagerly, lazily and as a template
- **THEN** the cell's access there is a fault, as it is without the page, and the cell counts the same memory as without it
