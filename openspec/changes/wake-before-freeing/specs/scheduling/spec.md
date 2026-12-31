# Delta: scheduling

## ADDED Requirements

### Requirement: A cell an ending cell woke
A cell that an ending cell woke SHALL be taken by an idle CPU, if one is idle,
without waiting for the ended cell's memory to be freed.

#### Scenario: A last word
- **WHEN** a cell sends a word to another and ends, and another CPU idles
- **THEN** the other runs before the memory of the one that ended is freed
