## ADDED Requirements

### Requirement: Addresses in snapshots
Loading a snapshot SHALL refuse one with a page or a write-or-execute range
below 64 KiB, one with a write-or-execute range in the range the kernel keeps
for model state, and one whose heap or mapping cursor no cell can have: a heap
that starts below 64 KiB, ends before it starts or grew past the start of the
mappings, or a cursor below that start or past the start of the range for model state.
The members of a bundle SHALL be held to the same.

#### Scenario: A page below 64 KiB
- **WHEN** a snapshot with a page record at 60 KiB is loaded
- **THEN** it is refused, and one with that page at 64 KiB is not

#### Scenario: A mapping cursor at 0
- **WHEN** a snapshot whose next mapping would be at address 0 is loaded
- **THEN** it is refused
