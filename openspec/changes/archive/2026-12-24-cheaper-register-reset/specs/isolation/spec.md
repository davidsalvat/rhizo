## ADDED Requirements

### Requirement: A cell loads only the kernel's segments
On x86_64 a cell SHALL load in a segment register only null and the user
segments of the kernel's descriptor table, which all start at 0. Loading
any other selector SHALL end the cell as any fault does.

#### Scenario: Every selector
- **WHEN** cells load each selector of the kernel's table, and past its end, in FS and GS
- **THEN** only null and the user segments load, FS then starts at 0 or at the cell's thread pointer and GS at 0, and every other selector ends its cell
