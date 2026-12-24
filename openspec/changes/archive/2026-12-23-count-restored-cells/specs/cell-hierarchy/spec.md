# cell-hierarchy delta

## ADDED Requirements

### Requirement: What a restored cell counts
A cell resumed in place SHALL count from then on what it counted when it
was suspended, less what was given back for it meanwhile; one restored
from bytes SHALL count its pages, files, names, sockets and pipes. Private
copies a cell takes as it leaves its domain SHALL count beside its files.

#### Scenario: Filled again
- **WHEN** a cell with an 8 MiB memory limit fills it with a mapping and a file, is suspended and resumed three times, lazily or eagerly, in place or from its snapshot's bytes, and writes on
- **THEN** it is refused as before the first suspend, and still runs

#### Scenario: Past its limit
- **WHEN** a restored cell counts more than its memory limit
- **THEN** it keeps what it has and gets no more, as one whose limit was lowered: calls that need memory fail, and a stack growth, or a first write to a page of the page cache, ends it

#### Scenario: Promoted beside its files
- **WHEN** a child that filled its limit with pages and a file, and shares pages with a sibling, is promoted to root by the host
- **THEN** its files still count beside its private copies

### Requirement: Pages still in the snapshot count
The pages of a restored cell that are still in its snapshot SHALL count
from the resume on, but for those that others share then, and from the
moment a cell without a memory limit gets one. Bringing one back SHALL NOT
be refused for the limit and SHALL NOT change the count, except that one
others shared and no longer do SHALL count from then on; unmapping one
SHALL take it off the count. A page touched when the machine has no frame for it SHALL end the
cell, as any fault that finds none.

#### Scenario: Unmapped before it is back
- **WHEN** a cell that filled its limit is resumed lazily, and unmaps half of a mapping and replaces the other half before their pages are back
- **THEN** it can write as many bytes more as it unmapped, less what it counts past its limit

#### Scenario: The other holder ends
- **WHEN** a cell that shares its pages with a copy of it is resumed lazily, fills its limit, and touches those pages after the copy ended
- **THEN** it gets them back, they count, and it has no more room

#### Scenario: Limited before its pages are back
- **WHEN** a cell without a memory limit is resumed lazily and gets a limit before it runs
- **THEN** what it counts includes the pages still in its snapshot at once
