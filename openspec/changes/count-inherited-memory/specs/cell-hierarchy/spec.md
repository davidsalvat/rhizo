## ADDED Requirements

### Requirement: Nothing set aside for pages that are there
What is set aside for a cell with a memory limit SHALL NOT include the pages
its snapshot still holds for it after a resume. It SHALL include the page
tables the cell needs to be resumed, also past its limit.

#### Scenario: Set aside while its pages come back
- **WHEN** a reserved root of 32 MiB holding 24 MiB is suspended and resumed lazily
- **THEN** no more than the 8 MiB it has unused is set aside for it, before and after it touches its pages

#### Scenario: A full copy of a template
- **WHEN** a copy of a template with nothing left of its limit is suspended, a cell without a limit takes all the memory it can, and the copy is resumed
- **THEN** it reads all its memory as it was

### Requirement: Model KV that suspended cells share
A page of model KV that suspended cells of a domain share SHALL count in full
for each, and SHALL be set aside once for each holder but one until that
holder goes. A resumed cell SHALL let go of its KV pages at the resume.

#### Scenario: One holder goes
- **WHEN** three forks with a memory limit are suspended with the same KV, one is resumed, and the snapshots of the others are dropped one after the other
- **THEN** after each step what is set aside is what the limits leave, and the KV once for each snapshot but one that holds it

## MODIFIED Requirements

### Requirement: Pages still in the snapshot count
The pages of a restored cell that are still in its snapshot SHALL count
from the resume on, and from the moment a cell without a memory limit gets
one. Those others share SHALL count then if its family of forks counts them,
else once the cell writes them. Bringing one back SHALL NOT be refused for the
limit; unmapping one SHALL take it off the count. A page touched when the
machine has no frame for it SHALL end the cell.

#### Scenario: Unmapped before it is back
- **WHEN** a cell that filled its limit is resumed lazily, and unmaps half of a mapping and replaces the other half before their pages are back
- **THEN** it can write as many bytes more as it unmapped, less what it counts past its limit

#### Scenario: The other holder ends
- **WHEN** a cell with a memory limit that shares its pages with a copy of it is resumed lazily, and touches those pages after the copy ended
- **THEN** they count from the resume on, it gets them back, and it has no more room for them

#### Scenario: Limited before its pages are back
- **WHEN** a cell without a memory limit is resumed lazily and gets a limit before it runs
- **THEN** what it counts includes the pages still in its snapshot at once
