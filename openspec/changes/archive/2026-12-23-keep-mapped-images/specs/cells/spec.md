## MODIFIED Requirements

### Requirement: Executables kept loaded
The kernel SHALL load the segments of an executable it spawns once and
keep that space, never run, for later spawns of the same executable (at
most four executables). A later spawn SHALL start its cell on a copy of
the kept space with tables of its own, sharing its read-only pages and
with a private copy of every writable page; the cell SHALL be the one a
load would make.

#### Scenario: Spawned again
- **WHEN** a cell of an executable writes its static data and ends, and two more cells of it are spawned
- **THEN** each of them finds the executable's values and sees only its own writes

#### Scenario: A cell from a kept executable
- **WHEN** a cell started from a kept executable is suspended, resumed and forked
- **THEN** the resumed cell and its children run to their end as cells of a loaded executable do

### Requirement: Kept executables give way to cells
The frames of kept executables SHALL belong to the kernel and SHALL be
taken like a cell's, never from the kernel's reserve. When memory for cells
runs short, the kernel SHALL drop every kept executable, except those of
which cells map more than the drop would free, before it refuses memory to
any cell.

#### Scenario: Memory runs short
- **WHEN** executables are kept and every other frame cells may take is in use
- **THEN** a new cell still spawns and runs to its end, and once it has ended and the kept executables are dropped, free memory is what it was before

#### Scenario: Memory runs short while cells map an executable
- **WHEN** two cells of an executable are live, memory for cells runs out, and one of them moves into the other's domain
- **THEN** the move succeeds, as the pages they share are still public

#### Scenario: Cells that unmapped most of an executable
- **WHEN** the cells of a kept executable have unmapped all but one of its pages and memory runs short
- **THEN** the executable is dropped and the pages no cell maps are free

## ADDED Requirements

### Requirement: The place of a fifth executable
A fifth executable to keep SHALL take the place of the least recently
spawned of those a shortage of memory would drop, or of the least recently
spawned if there is none.

#### Scenario: More executables than are kept
- **WHEN** two cells of an executable are live, five other executables are spawned and end, and one of the two cells moves into the other's domain with no memory free for cells
- **THEN** the move succeeds, as the pages they share are still public
