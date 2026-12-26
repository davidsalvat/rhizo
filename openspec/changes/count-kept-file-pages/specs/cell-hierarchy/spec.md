## MODIFIED Requirements

### Requirement: Everything a cell takes is charged
The memory a cell's actions take SHALL count against its memory limit:
pages and page tables, file data and names, thread and socket records,
socket queues and network buffers, channel queues, and the pages of files
it maps, except public ones, which are the host's.

#### Scenario: Files count
- **WHEN** a cell with an 8 MiB memory limit writes a file until refused
- **THEN** it is refused with `ENOSPC` or `ENOMEM` having taken at most 8 MiB in all
