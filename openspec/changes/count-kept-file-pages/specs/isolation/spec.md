## MODIFIED Requirements

### Requirement: File pages kept per domain
Pages of mapped files SHALL be shared only between cells of one domain
without a memory limit, except pages of public objects: the page cache
SHALL be keyed by domain (or public) and by contents, and bounded and
emptied per domain. A cell whose memory is limited SHALL map copies of its
own, counted against its limit. Public pages SHALL be loaded when published
and never evicted while published or mapped.

#### Scenario: Flushing another domain
- **WHEN** a cell maps more file pages than its domain may keep, while a cell of another domain maps a library page again and again
- **THEN** the second cell's mappings stay cache hits, and its page is never copied again

#### Scenario: Changing files under a limit
- **WHEN** a cell with an 8 MiB memory limit writes new contents into a file and maps them, 1024 times or until refused, keeping every mapping
- **THEN** it is refused having taken at most 8 MiB and 1 MiB of the kernel's records, whatever its domain may keep, and a cell without a limit still gets the memory left

#### Scenario: A limited child of an unlimited root
- **WHEN** a child with a memory limit maps a private file that its root, which has no limit, maps too
- **THEN** the child's pages are copies of its own and count against its limit

### Requirement: Mapped file pages stay within the domain's kept pages
The page cache SHALL keep a domain's file page while a cell maps it, so
the pages a domain's cells map from the cache never exceed the pages kept
for that domain; a file page with no room SHALL be the cell's own copy,
counted in its quota. A page kept SHALL take its frame only: once no file
holds the bytes it was filled from, the kernel keeps no other copy of them.

#### Scenario: New file contents mapped without end
- **WHEN** a cell without a memory limit, in a domain that keeps 64 file pages, writes new contents into a 64 KiB file and maps them 1024 times, keeping every mapping
- **THEN** the domain keeps 64 pages, the cell counts the rest, and every frame comes back when it ends

#### Scenario: Old contents of a file mapped
- **WHEN** the same cell runs in a domain that keeps 1024 file pages
- **THEN** each page kept takes one frame, though the file no longer holds its contents

#### Scenario: A file written after a map
- **WHEN** a cell maps a page of a file, writes to the file in any way (part of the page, all of it, a cut inside it) and maps the page again
- **THEN** the new mapping has the new bytes and the first one keeps the old ones

## ADDED Requirements

### Requirement: A cell's first limit counts what it maps
When the memory of a cell becomes limited, by a limit set on it, by its
making as a child or by a move, the file pages it maps that were kept for a
domain SHALL count against the limit at once and become copies of its own
before it runs again. If the machine has no memory for them, the limit,
child or move SHALL be refused and change nothing. Without such pages this
SHALL cost no walk of its memory.

#### Scenario: A limit on a running program
- **WHEN** the host sets a memory limit on a cell that maps private file pages kept for its domain
- **THEN** the cell reads the same bytes, counts those pages, and the frames no other cell maps come back

#### Scenario: A copy as a child of a cell without a limit
- **WHEN** a cell without a memory limit that maps private files makes a copy of itself as its child
- **THEN** the child counts those pages and maps copies of its own, and its parent keeps its mappings

#### Scenario: Only published files
- **WHEN** a cell that maps only published files makes a copy of itself as its child
- **THEN** no page is copied and the child is made in as many instructions as before

### Requirement: Copies for a limit are made in parts
The copies a cell takes for its first limit SHALL be made in parts of at
most 512 pages, as its own CPU time, and between two parts the host SHALL be
served. A cell ended between two parts SHALL give back everything set aside
for it.

#### Scenario: Ended half way
- **WHEN** a cell that maps 65,536 kept pages gets a limit and is ended after a few parts
- **THEN** the host waits at most 5 ms for it, and every frame comes back
