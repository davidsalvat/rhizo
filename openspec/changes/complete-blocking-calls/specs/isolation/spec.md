## ADDED Requirements

### Requirement: Long console writes give up the CPU
A cell's write to its console SHALL let other cells run after at most 64 KiB
of output, whatever its length and however its buffers overlap, and SHALL
still return the full count.

#### Scenario: One buffer named many times
- **WHEN** a cell writes 1,024 entries naming one 16 KiB buffer to its console with one `writev`, next to a cell that prints ten times and ends
- **THEN** the second cell ends before the `writev` returns
