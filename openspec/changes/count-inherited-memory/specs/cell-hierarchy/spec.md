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

### Requirement: A move that copies checks first
A move of cells into another domain SHALL be refused with `ENOMEM` before any
of them copies what it shares, unless each cell's limit holds its copies,
memory holds the largest of them, and the scheduler has room for the move. That
room SHALL stay set aside from each cell's copies to the next, whatever other
cells take meanwhile.

#### Scenario: Refused before it copies
- **WHEN** a cell promotes a child whose subtree has two cells that share pages, and the limit of the second, or what memory is free, or the scheduler, has no room
- **THEN** the promotion is refused, no page was copied, and as much is set aside as before

#### Scenario: A family that shares only within itself
- **WHEN** a cell whose subtree has a template and eight copies of it, sharing 2 MiB among them, moves into another domain with 2 MiB of memory free, or with less than one copy takes
- **THEN** it moves and each copy has its own pages, or it is refused and no page was copied

### Requirement: Copies of a refused move stay
Copies made before a later refusal of the move SHALL stay with the cells that
made them, which count them. Nothing SHALL stay set aside for the others. Asked
again, such a cell SHALL copy nothing more, but at most once if the kernel
dropped in between, for a request that this served, an executable it had kept
loaded whose pages the cell maps.

#### Scenario: Asked again after a copy
- **WHEN** a promotion is refused after one of two cells took its copies, and is asked again
- **THEN** the first cell copies nothing more, and the second takes its own

#### Scenario: Refused again and again
- **WHEN** memory lacks room for a template that still shares its pages with a cell that stays, and a cell asks for the promotion again and again
- **THEN** the other cells copied once, further tries copy nothing and set nothing aside, and each counts for the cell that asks

### Requirement: Who asks for a move pays for it
The CPU time of the check and of the copies of a move, or of a child made of
another domain's template, SHALL count for the cell that asked, also when it is
refused, and for nobody when the host asked.

#### Scenario: Refused, and charged
- **WHEN** a cell asks for a promotion that is refused for memory, and the host asks for the same
- **THEN** the cell used CPU time by its request, and no cell did by the host's

### Requirement: A program with its parent's files
A child that runs a program of its parent's files, made at the request of a
parent with a memory limit, SHALL count against its own limit the file data
its parent counts, as a fork does, until it deletes it or ends. If its limit
does not hold that data the request SHALL fail with `ENOMEM` and change
nothing. Files the parent started with and does not count SHALL ask for no
room.

#### Scenario: The parent deletes the file
- **WHEN** a cell with a limit writes a file, starts a program with its files as a child and deletes the file, three times
- **THEN** each child counts the file until it ends, and the cell and its children together count no less than they hold and no more than the cell's limit

#### Scenario: No room for the file data
- **WHEN** a cell that wrote 2 MiB of files asks for such a child with 1 MiB
- **THEN** it is refused with `ENOMEM`, and what the cell counts and what is set aside are as before

#### Scenario: A large library
- **WHEN** a cell started with 8 MiB of files, which it did not write, asks for such a child with 1 MiB
- **THEN** the child runs

### Requirement: A cell can read the reply to its request
What sharing its files makes a cell count SHALL be counted before a child it
asks for shares them. The limit of the cell SHALL NOT refuse it the reply,
whichever it is and however far the child is made when it looks for it.

#### Scenario: No room for the reply
- **WHEN** a cell whose limit leaves little or nothing besides what a child takes asks for a copy of itself, and looks for the reply on another CPU while the copy is made
- **THEN** it reads the reply and goes on, whether the child was made or refused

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
