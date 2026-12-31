## MODIFIED Requirements

### Requirement: Quotas are cell state
A cell's quotas SHALL travel with it: a fork and a copy of a template SHALL
have the cell's quotas, and a resumed snapshot SHALL have the cell's quotas
and the CPU time it had used. A fork and a copy SHALL have none of the
cell's CPU time. A fork of a cell with a memory limit SHALL start with the
memory the cell counts, as it maps the same pages.

#### Scenario: Copies keep the quotas
- **WHEN** a cell with descriptor and socket quotas is forked, frozen and copied, and suspended and resumed, and each copy opens until refused
- **THEN** every copy stops at the same quotas as the cell

## ADDED Requirements

### Requirement: Copies of a template count what they write
A copy with a memory limit of a template SHALL count the pages of the
template it writes, not those it only shares. A template of a child, or of
a cell that shared memory with one with a memory limit, SHALL be counted in
its copies as in forks.

#### Scenario: A copy of a template larger than its limit
- **WHEN** a copy with a memory limit of 8 MiB of a template holding 24 MiB reads all of them and writes 4 MiB of them
- **THEN** it runs, and counts at least the 4 MiB and less than 8 MiB

#### Scenario: A copy counts the pages it writes
- **WHEN** a copy of a template of 2 MiB and 4 KiB pages writes them in any order, under limits that change
- **THEN** after each write it counts the frames it holds, never more than its limit, what the limit leaves is set aside, and a write is refused only at the limit

#### Scenario: A copy that writes 2 MiB pages
- **WHEN** a copy with a memory limit of 8 MiB of a cell holding 16 MiB in 2 MiB pages writes them, be it a fork, a root, a child, one a cell asked for or a module
- **THEN** it counts the 4 MiB it writes, and is refused at its limit if it writes all 16 MiB

#### Scenario: Many copies that write 2 MiB pages
- **WHEN** the copies of 5 MiB a cell of 24 MiB asked for, as many as its limit has room for, write the 2 MiB pages of their template, next to a cell without a limit that took memory until refused
- **THEN** each counts what it writes, all of them hold 24 MiB at most, and a reserved root of 32 MiB still takes all of its 32 MiB

### Requirement: What copies share of a template is the host's
What copies share with a root's template SHALL be the host's, also after the
template ended: each copy SHALL count what it counted before, and what they
share SHALL come back when the last of them ends. The same SHALL hold for the
data of a file-only module and the cells that mount it. Only what the operator
loaded or froze SHALL be held so, and no request of a cell SHALL add to it.

#### Scenario: Who has what copies share of a template that ended
- **WHEN** a template of 16 MiB that is a root ends while two copies of it live, in one domain, in two, or below a parent whose end ends the template and keeps one copy as a root
- **THEN** each copy that lives counts what it counted before, no more memory is held than before, and all of it comes back when the last copy ends

#### Scenario: The template of a child ends with its parent
- **WHEN** a child that has a memory limit is frozen, copied twice, and its parent ends, which keeps one copy as a root
- **THEN** that copy counts the template's pages as it did before, and all of them come back when it ends

#### Scenario: Files of a module that was unloaded
- **WHEN** a cell with a memory limit adds a file-only module, and the module is unloaded
- **THEN** the cell still reads the files and counts what it counted before, and their memory comes back when it ends

### Requirement: A cell past its limit goes on with its files
A call of a cell that counts more than its memory limit SHALL NOT be refused
for the limit when it counts nothing more, also when a copy of the cell
shares its files.

#### Scenario: Past its limit beside a copy
- **WHEN** a cell past its memory limit, whose files a copy shares, reads, closes and removes files
- **THEN** each call succeeds, and making a directory is refused (`ENOSPC`)

### Requirement: Memory set aside is free memory
The kernel SHALL NOT set aside more memory for cells than is free. A page
that a cell with a memory limit gives back while another cell maps it SHALL
NOT add to what is set aside.

#### Scenario: A page a copy still holds
- **WHEN** a reserved root of 32 MiB unmaps 24 MiB that its fork still holds, next to a cell without a limit that took memory until refused
- **THEN** another reserved root of 32 MiB still takes all of its 32 MiB

#### Scenario: A cell that forks itself
- **WHEN** a cell limited to 96 MiB takes 40 MiB, forks a child of itself with a limit of 48 MiB and unmaps the 40 MiB, and does so again as often as it is allowed
- **THEN** its subtree never holds more than 96 MiB, and a reserved root of 32 MiB in another domain still takes all of its 32 MiB

#### Scenario: Forks that ended
- **WHEN** a reserved root of 32 MiB takes 24 MiB, is forked, unmaps them and its fork ends, ten times, and then a cell without a limit takes memory until refused
- **THEN** the root still takes all of its 32 MiB

#### Scenario: The template of a child is dropped
- **WHEN** a child of 16 MiB of a reserved root of 32 MiB is frozen holding 12 MiB, copied, and its template dropped, next to a cell without a limit that took memory until refused
- **THEN** another reserved root of 32 MiB still takes all of its 32 MiB

#### Scenario: A limit removed and set again
- **WHEN** the host removes and sets again the memory limit of a forked root ten times, and the root and its fork end
- **THEN** the memory cells can take is what it was before the root started

#### Scenario: A file a copy still holds
- **WHEN** a cell with a memory limit is forked and empties the files its copy still holds, next to a cell without a limit that took memory until refused
- **THEN** no memory is set aside that is not free, and a reserved root of 32 MiB still takes all of its 32 MiB

#### Scenario: Files written after a fork
- **WHEN** a cell with a memory limit and its copy each write the whole file they share again, next to a cell without a limit that took memory until refused
- **THEN** no write is refused, and a reserved root of 32 MiB still takes all of its 32 MiB

#### Scenario: A copy with files is suspended
- **WHEN** one of two copies that share files with a cell with a memory limit is suspended next to a cell without a limit that took memory until refused, and then the others empty those files and end
- **THEN** no memory is set aside that is not free, and none stays set aside once the suspended copy was resumed and ended

#### Scenario: A cell that never forks
- **WHEN** a cell with a memory limit writes and deletes files, and makes and closes pipes, many times its limit in all, next to a cell without a limit that took memory until refused
- **THEN** none of its calls is refused for memory

### Requirement: A fork holds what it inherits within its limit
A cell's request for a copy of itself with a memory limit below what the
cell counts SHALL be refused with `ENOMEM`, and SHALL make nothing.

#### Scenario: A child too small
- **WHEN** a cell limited to 64 MiB holding 24 MiB asks for a copy of itself limited to 4 MiB
- **THEN** it is refused with `ENOMEM`, no cell is made and its budget is unchanged

### Requirement: A first limit counts what the cell alone holds
A cell that gets its first memory limit SHALL count the pages it alone
holds, and those it shares with other cells only as it writes them, wherever
in the hierarchy it runs.
A suspended or parked one SHALL have what its limit leaves set aside, and the
page tables it runs again with.

#### Scenario: First limit beside a copy
- **WHEN** a cell without a limit is forked, gets a limit of 32 MiB, and unmaps 24 MiB its copy still holds, next to a cell without a limit that took memory until refused
- **THEN** a reserved root of 32 MiB still takes all of its 32 MiB

#### Scenario: A first limit wherever a cell runs
- **WHEN** a copy of a published template gets its first limit, by itself, as a root, below a parent, or made by a cell as a child or a module, and writes the pages it shares
- **THEN** it counts each page it wrote once, also after it gets another limit, what it does not use of its limit is set aside, and all of it comes back when it ends

#### Scenario: First limit while parked
- **WHEN** a parked cell a notice waits for, alone or sharing its pages with a copy, gets its first memory limit
- **THEN** it counts what the same cell not parked would, and wakes with all the memory cells may take in use

#### Scenario: First limit while suspended
- **WHEN** a suspended cell without a limit, alone or sharing its pages with a copy, gets a limit of what it uses, and is resumed next to a cell without a limit that took memory until refused
- **THEN** it runs on with its memory, and a reserved root of 32 MiB still takes all of its 32 MiB

#### Scenario: A first limit on a resumed cell
- **WHEN** a cell, a copy or a fork is suspended and resumed, lazily or whole, before or after it wrote its pages, and gets its first limit while suspended, as it is back, after it wrote or after it unmapped its pages
- **THEN** it counts each frame it holds once then, after each later step and after another limit, and a first limit below what it holds and has still to come back is refused

### Requirement: A first limit below what a cell holds
A first limit given to a cell where it is SHALL be refused, changing nothing,
if what the cell holds does not fit in it, be its pages mapped, still to come
back after a resume, or in a snapshot. A cell that moves below a parent
with such a limit SHALL keep what it holds and get no more.

#### Scenario: A first limit below what a cell holds
- **WHEN** a cell without a limit that holds 1 MiB is given a limit of 512 KiB where it is, and another moves below a parent with that limit
- **THEN** the first is refused and runs on without a limit, and the second keeps its 1 MiB and is refused the next page it asks for

### Requirement: Writes to shared pages are set aside for
A write by a cell with a memory limit to a page it shares since a fork
SHALL succeed whatever memory other cells took, and SHALL NOT take memory
set aside for a cell outside its family of forks. A 2 MiB page SHALL count
in a cell's memory with the page table that splitting it needs.

#### Scenario: A forked cell beside a full machine
- **WHEN** a reserved root of 32 MiB holding 24 MiB is forked, a cell without a limit takes memory until refused, and the root and its fork each write every page of the 24 MiB
- **THEN** every write succeeds, and another reserved root still takes all of its limit

#### Scenario: At its limit, no 2 MiB block free
- **WHEN** a reserved root holding 2 MiB pages is at its limit and forked, no 2 MiB block is free, and the root and its fork each write one byte in each page
- **THEN** every write succeeds, and both still count their limit

### Requirement: Resume within the memory set aside
A suspended cell with a memory limit SHALL be resumed within what was set
aside for it, whatever other cells took meanwhile.

#### Scenario: Resumed beside a full machine
- **WHEN** a reserved root of 32 MiB holding 24 MiB is suspended, and resumed lazily while a cell without a limit holds all the memory it could take
- **THEN** it runs on with its memory, and another reserved root still takes all of its limit
