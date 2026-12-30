## MODIFIED Requirements

### Requirement: Kept executables give way to cells
The frames of kept executables SHALL belong to the kernel and SHALL be
taken like a cell's, never from the kernel's reserve. When memory for cells
runs short, the kernel SHALL drop of the kept executables, except those of
which cells map more than the drop would free, and of the published file pages
no cell maps, as much as the request lacks before it refuses it, and nothing if
all of it would not serve the request.

#### Scenario: Memory runs short
- **WHEN** executables are kept and every other frame cells may take is in use
- **THEN** a new cell still spawns and runs to its end, and once it has ended and the kept executables are dropped, free memory is what it was before

#### Scenario: Memory runs short while cells map an executable
- **WHEN** two cells of an executable are live, memory for cells runs out, and one of them moves into the other's domain
- **THEN** the move succeeds, as the pages they share are still public

#### Scenario: Cells that unmapped most of an executable
- **WHEN** the cells of a kept executable have unmapped all but one of its pages and memory runs short
- **THEN** the executable is dropped and the pages no cell maps are free

#### Scenario: Only what is missing
- **WHEN** two executables and a published page are kept unused, no other frame is free, and a cell without a limit asks for what the page and the older executable hold
- **THEN** it gets it, and the newer executable stays

#### Scenario: A request that cannot be served
- **WHEN** a cell asks again and again for more than its limit, or one without a limit for more than memory and all that is kept hold
- **THEN** each request is refused and what is kept stays

#### Scenario: A parked cell
- **WHEN** no frame is free and a parked cell without a limit needs its page tables, for the host, for a signal or to run
- **THEN** what is kept loaded gives way only if it makes up for all they lack, by no more than that, and else stays

#### Scenario: Served once something is unused
- **WHEN** a request was refused while a cell mapped the kept executable, and that cell has ended
- **THEN** the same request is served

## ADDED Requirements

### Requirement: A limit answers for its cell
A request of a cell for memory past its limit SHALL be refused by the limit
alone. What it takes within its limit SHALL drop nothing kept loaded while a
quarter of the kernel's reserve is left. Nor SHALL the room its children and
moves take in the kernel's tables and records, which comes from that reserve,
down to a quarter of it, or is refused.

#### Scenario: Within its limit
- **WHEN** no other frame is free, and cells with a limit take all of it, or make children again and again
- **THEN** they are served, and what is kept loaded stays

#### Scenario: Less than a quarter of the reserve
- **WHEN** the kernel takes its reserve to the last frame while cells with a limit take all they were promised
- **THEN** none is refused, nothing is dropped before a quarter of the reserve is left, and then what makes up for it, once

#### Scenario: A queue within the limit
- **WHEN** no other frame is free, little more than a quarter of the kernel's reserve is left, and a cell with a limit fills a pipe
- **THEN** the write succeeds, and what is kept loaded stays

#### Scenario: Past the reserve
- **WHEN** a cell asks for a child whose room would leave less than a quarter of the kernel's reserve
- **THEN** it is refused with `ENOMEM`, and nothing has changed

#### Scenario: A mapping larger than the limit over the cell's own pages
- **WHEN** a cell maps with `MAP_FIXED`, over pages it has written, more than its whole limit
- **THEN** it is refused with `ENOMEM`, and the pages hold what they held

### Requirement: Lists as long as what cells hold
A list of the kernel whose size grows with what cells hold SHALL be asked for
whole before it is filled, and the request that needs it SHALL be refused
without room for it.

#### Scenario: A list as long as what cells hold
- **WHEN** a large template is published, and a cell with a limit promotes its child with less room beside a quarter of the kernel's reserve than the list of the shared pages takes
- **THEN** it is refused, nothing has changed, and the same request is served once there is room

### Requirement: A cell's own part counts once
Of what an operation sets aside, the part that comes out of what a cell's
memory limit leaves SHALL count once: until the cell counts it, neither is it
promised to the cell besides, nor is less promised to it than its limit leaves.
A cell without a limit SHALL be refused all that is set aside, as before.

#### Scenario: Files, a copy, a suspend and a resume within a limit
- **WHEN** a cell with a limit writes files, is copied, is suspended and is resumed, by the host and by its own calls
- **THEN** at no time are fewer frames free beside those promised to cells than before, but for the tables and records the kernel takes for it and the limit its copy gets

#### Scenario: An operation that is refused
- **WHEN** no memory is left and a write, a suspend and a resume of such a cell are refused
- **THEN** nothing they set aside stays so

### Requirement: Idle pages of the kernel serve cells
The pages that the kernel's own heap keeps idle, while it holds less than
1 MiB, SHALL serve a request before anything kept loaded is dropped for it, the
kernel's reserve gives it or it is refused.

#### Scenario: Idle pages of the kernel
- **WHEN** no frame is free but those the kernel's heap keeps idle, and cells ask for as much as half of them
- **THEN** the request is served, and one that is refused again and again has the heap looked through once at most
