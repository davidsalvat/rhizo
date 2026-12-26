## MODIFIED Requirements

### Requirement: Hostile calls get answers, not crashes
Whatever call number and arguments a cell passes, the kernel SHALL answer
with a value or a negated Linux `errno`, SHALL NOT panic, and SHALL leave
kernel memory unchanged; once the cell ends, every frame it held SHALL be
free again. No count of references to a frame that a cell can grow
(mapping one file page again and again) SHALL overflow or panic: past its
bound, the cell gets a copy of the page instead.

#### Scenario: Random calls
- **WHEN** a cell makes 20000 system calls with numbers and arguments from a fixed-seed generator, next to another cell
- **THEN** every result is a value or an errno, both cells finish, and running it again leaves memory as it was

#### Scenario: One page mapped without end
- **WHEN** a cell maps the first page of a published library 70000 times, next to another cell
- **THEN** every mapping reads the file's bytes, both cells finish, the kernel keeps running, and every frame comes back

### Requirement: No cell reads another through shared counters
What the kernel tells a cell about memory (`sysinfo`) and the ephemeral
ports it gives a cell SHALL NOT depend on what other cells allocate or
bind, and no cell SHALL make the kernel drop the kept file pages another
cell maps (findings S24 to S26 in `docs/security.md`). Ports other cells
hold, pages other cells keep in the cache, cell identifiers and errors
from pools all cells share are outside this requirement (change
`add-cell-hierarchy`).

#### Scenario: Free memory
- **WHEN** a cell with a 32 MiB memory quota, a reserved root whose limit the kernel sets aside, reads `sysinfo`, then again while another cell holds 16 MiB
- **THEN** it reads 32 MiB of total memory both times and the same free memory

#### Scenario: Ports
- **WHEN** another cell binds 100 sockets to ephemeral ports and closes them between two binds of a cell to port 0
- **THEN** the cell's two ports are one apart

#### Scenario: Page cache
- **WHEN** a cell takes memory until refused while another cell maps a page of a published library
- **THEN** that page stays kept

## ADDED Requirements

### Requirement: Mapped file pages count
The file pages a cell maps, but for those the kernel keeps for the host,
SHALL count in its memory quota as its own memory, whenever it got the
quota and whoever else maps the same file; a mapping past the quota SHALL
fail with `-ENOMEM`.

#### Scenario: New file contents mapped without end
- **WHEN** a cell with an 8 MiB memory quota writes new contents into a 64 KiB file and maps them, 1024 times or until refused, keeping every mapping, next to a cell without quota that asks for 16 MiB
- **THEN** the kernel's free memory drops by at most 8 MiB and 1 MiB for the first, the other gets all it asked for, and every frame comes back when both end

#### Scenario: One private program, many children
- **WHEN** a cell starts eight children with a memory limit from one program in its own files
- **THEN** each child counts the pages it maps of it, and together they take no more than their limits

#### Scenario: A child too small for its program
- **WHEN** a cell asks for a child that runs a program of its own files with a memory limit below what the program takes to load
- **THEN** it is refused with `ENOMEM`, no child stays and the parent has its budget back

#### Scenario: Limited after it mapped
- **WHEN** a cell without a memory quota maps a file of its own and then gets a quota
- **THEN** the mapped pages count in it

## REMOVED Requirements

### Requirement: File pages kept per domain
**Reason**: No page is kept for a domain any more. Published pages are the
subject of "Public objects" in `cell-hierarchy`.
**Migration**: None: cells see the same bytes.

### Requirement: Mapped file pages stay within the domain's kept pages
**Reason**: Replaced by "Mapped file pages count": there are no kept pages a
cell could stay within.
**Migration**: None.
