## MODIFIED Requirements

### Requirement: Everything a cell takes is charged
The memory a cell's actions take SHALL count against its memory limit:
pages and page tables, file data and names, thread and socket records,
socket queues and network buffers, channel queues, and the pages of files
it maps, except the published ones, which are the host's.

#### Scenario: Files count
- **WHEN** a cell with an 8 MiB memory limit writes a file until refused
- **THEN** it is refused with `ENOSPC` or `ENOMEM` having taken at most 8 MiB in all

### Requirement: Content sharing stays in its domain
Public objects apart, the kernel SHALL share a frame by content (frames a
snapshot refers to, and any later cache keyed by content) only between
cells of one domain, with the domain's identifier in the key, and never a
page of a private file.
It SHALL never merge frames by scanning memory. A cell that leaves its
domain SHALL first take private copies of the pages it shares with it,
public objects' pages excepted, or the move SHALL fail with `ENOMEM`.

#### Scenario: Same file in two domains
- **WHEN** cells of two domains map the same page of a private file copied into both, and a cell of the first domain maps it again
- **THEN** each mapping has a frame of its own, counted for the cell that made it

#### Scenario: Promoted cell
- **WHEN** a cell forked inside a domain is promoted to root and its former sibling writes every page they shared
- **THEN** the promoted cell already held private copies, and its writes to those pages copy nothing

### Requirement: Published pages give way to cells
Short of memory, the published pages no cell maps SHALL give way, as
executables kept loaded do. While its publication lasts, the next cell
that maps one SHALL have it filled again for every cell, on no cell's
account, if the kernel has memory it would give a cell without a limit:
never from its reserve or what is set aside. Without it, that mapping SHALL
get a copy of the cell's own. A page not published any more SHALL not come
back.

#### Scenario: Short of memory
- **WHEN** a cell needs frames that only published pages no cell maps hold
- **THEN** those pages give way and the cell gets its frames, while the published pages a cell maps stay

#### Scenario: Back after a shortage
- **WHEN** the published pages of a program gave way, and later two cells with a memory limit below the program's size start it
- **THEN** both run, share its frames, and each counts what it would have counted before the shortage
