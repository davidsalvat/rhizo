## MODIFIED Requirements

### Requirement: File pages shared between cells
The kernel SHALL keep each page of an executable or library the host
published in one frame, by the identity of its contents, and SHALL map
that frame into every mapping of the same bytes, in any cell, read-only; a
write SHALL go to a private copy. Any other file page SHALL be a copy of
the mapping cell's own. No mapping SHALL get bytes its file no longer has.

#### Scenario: Two cells of one program
- **WHEN** two cells of the same dynamically linked program are started from the same published files
- **THEN** their interpreter's code is the same frame in both, and each sees only its own writes to its data

#### Scenario: A file written after it was mapped
- **WHEN** a cell maps a file, published or its own, writes to it in any way (part of a page, all of it, a cut inside it) and maps it again
- **THEN** the new mapping holds the new bytes and the earlier mappings the old ones

#### Scenario: Kept pages give way
- **WHEN** dynamically linked cells have ended and the kept executables and pages are dropped
- **THEN** free memory and the kernel heap are what they were before the cells started

## ADDED Requirements

### Requirement: No cell evicts the published pages another maps
Kept file pages SHALL belong to the kernel, be taken like a cell's memory
(never from its reserve) and, if unmapped, be dropped with the kept
executables before memory is refused to any cell. No cell SHALL make the
kernel drop one that a mapping uses.

#### Scenario: Memory pressure from another cell
- **WHEN** a cell maps a page of a published library, and another cell takes memory until it is refused
- **THEN** the first cell's page stays kept

## REMOVED Requirements

### Requirement: No cell evicts the pages another maps
**Reason**: Replaced by "No cell evicts the published pages another maps":
the kernel keeps no other pages, and their number has no limit a cell could
reach.
**Migration**: None.
