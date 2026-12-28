# Isolation: changes

## ADDED Requirements

### Requirement: Copies of shared files ask for memory
Before the kernel copies any part of the files a cell shares with its
copies, it SHALL make sure of the memory for it, keeping its reserve.
Without it the cell's call SHALL fail with `ENOMEM`, or `ENOSPC` when it
writes or truncates a file, and SHALL change nothing. An operation of the
host SHALL be refused in the same way.

#### Scenario: Many copies change a large directory
- **WHEN** a cell with 4,095 directories of the longest names is forked 200 times and each copy removes one
- **THEN** each removal works or fails with `ENOMEM`, the kernel keeps running, and every frame comes back

#### Scenario: The host changes many copies
- **WHEN** the host gives a handle to each of 100 copies of a cell with thousands of names, with memory left for some
- **THEN** those that do not fit are refused and hold nothing new, the kernel's reserve is not spent, and the same grant works with memory free again

#### Scenario: Copies with handles
- **WHEN** a cell that holds a handle is forked 100 times and there is no memory for the files of all copies
- **THEN** the fork is refused, no copy is left, and every frame comes back

#### Scenario: Copies that inherit no view
- **WHEN** a cell whose files take 8 MiB, half of them in a view it owns, is forked 8 times past the longest chain of grants with 6 MiB left
- **THEN** each copy has all the files as they were, sees nothing the others write, and holds no grant

#### Scenario: Copies of a view's owner
- **WHEN** a cell that owned a view with a thousand names lost it, and 200 copies of the cell each add a file there with little memory left
- **THEN** those that do not fit are refused and change nothing, reading the files needs no memory, and neither does the end of a copy

#### Scenario: Several CPUs at once
- **WHEN** copies of a cell change a large directory on 4 CPUs at once with little memory left
- **THEN** the kernel's reserve is not spent on their copies

#### Scenario: Refused, then with memory
- **WHEN** a copy's removal of a name fails with `ENOMEM` and memory is free again later
- **THEN** the name was still there and the same call removes it

### Requirement: Files the host writes
A file the host writes into the files of a cell that runs SHALL count
against that cell's memory as one the cell writes: its data and the names it
makes, less what it writes over. Without room in the cell's memory limit, or
in the machine's memory, the write SHALL be refused and SHALL change and
count nothing.

#### Scenario: Written, written over and refused
- **WHEN** the host writes ten blocks into a new file of a cell, then five bytes in their place, then more than the cell's limit leaves
- **THEN** the cell counts the ten blocks and two names, then one block, and the last write is refused with the five bytes still there

### Requirement: Inherited files count for the copy
The tables and names a copy inherited SHALL count against its memory when it
makes them its own. A cell with a memory limit that has room for them SHALL
NOT be refused them, whatever other cells took.

#### Scenario: Limited cell beside a full machine
- **WHEN** a cell without a limit took every frame it could, or 200 copies changed their files until refused, and a copy with a memory limit makes its first directory and its first file
- **THEN** both calls work

#### Scenario: Limited cell with a long file
- **WHEN** a cell with a memory limit writes a file of its own while all other memory is set aside for others
- **THEN** it can fill its limit

#### Scenario: Tables counted once after a resume
- **WHEN** a cell with a memory limit is copied, changes its files, is suspended and is resumed, several times
- **THEN** what it counts does not grow from one resume to the next

### Requirement: Copies count while others hold the old ones
What a cell with a memory limit copies of its files' tables, directories,
block lists, pipes and `epoll` lists because other cells hold them SHALL
count against its memory as far as its limit leaves room, until no other
cell holds the old ones. The cell SHALL NOT be refused what fits its limit
because of what other cells took, and SHALL have the memory back when it asks
for more than its limit leaves. File data is not covered.

#### Scenario: A source changes its directories beside a full machine
- **WHEN** a cell with a memory limit and 1500 directories is forked, a cell without a limit takes every frame it can, and the source makes a directory in each of its own
- **THEN** every call works, and the source counts 1 KB more for each directory

#### Scenario: The copy ends
- **WHEN** the copy ends and the source asks for more memory than its limit leaves
- **THEN** what it counted for the old directories no longer counts

#### Scenario: The copy is left alone with the old ones
- **WHEN** a source with a memory limit changed a directory, its copy without a limit is the only holder of the old one, and no memory is left for cells
- **THEN** the copy's change of that directory fails with `ENOMEM` and takes nothing of the kernel's reserve

### Requirement: The list of old ones is paid by its limit
A cell with a memory limit SHALL count, for each old one it counts for, its
place in the list of them, so that its limit bounds the list. What its limit
has no room for SHALL NOT be listed; it is asked of the kernel, and without
that memory the change SHALL fail with nothing changed, listed or counted.
This SHALL NOT keep any other cell from its own changes.

#### Scenario: More old ones than one look
- **WHEN** a cell with room in its limit counts for 16,384 old ones and changes one more thing a copy holds
- **THEN** the change succeeds and counts

#### Scenario: A limit full of old ones
- **WHEN** old ones fill a cell's limit, no memory is left for cells and it changes one more thing a copy holds
- **THEN** the change fails with `ENOMEM` and nothing is changed, listed or counted, a copy of the cell with room can still make its own changes, and once old ones as large are let go of the cell's change succeeds

### Requirement: A look at old ones is bounded
One call SHALL look through at most 16,384 old ones, starting where the last
look stopped. What other cells let go of before a look SHALL count no more
after as many looks, that one included, as the list has parts of 16,384. Until
then a call that wants memory may be refused.

#### Scenario: Only the last are let go of
- **WHEN** a cell counts for three times 16,384 old ones and the other cells let go of those a look would reach last
- **THEN** three looks later none of them counts, and all the others do

### Requirement: Block lists count
What a cell's memory counts for a file SHALL cover the list of its blocks,
written or not, and so SHALL what a volume's limit counts.

#### Scenario: Files written, cut and removed
- **WHEN** a cell writes, truncates, renames and removes files at random
- **THEN** what counts for it covers the memory its files' block lists take, and is what a restored copy of its files counts

### Requirement: Closing without memory
Unlike on Linux, a `close` refused because there is no memory for a copy
SHALL leave the descriptor open, and `dup2` and `dup3` over an open
descriptor SHALL leave both descriptors as they were. The end of a cell
SHALL need no memory and SHALL NOT be refused.

#### Scenario: Refused close
- **WHEN** a fork's first change to its descriptors is a `close` and there is no memory to copy them
- **THEN** it fails with `ENOMEM`, the descriptor still works, and closing it again with memory free succeeds

#### Scenario: Ending without memory
- **WHEN** a copy that shares its files ends while no memory is left
- **THEN** it ends and gives back all it holds

### Requirement: Inherited names are counted once
A copy of a cell SHALL count the names of a directory it inherited against
its memory before it changes that directory, also when no other cell holds
the directory any more. It SHALL never count more names than it holds,
however often the cells fork.

#### Scenario: Fork and change, again and again
- **WHEN** a cell forks and changes the same directory many times, its copies ending in between
- **THEN** the memory counted for it does not grow

#### Scenario: The source changes first
- **WHEN** a cell forks, changes a directory, and its copy then changes the same directory
- **THEN** the names of the directory are counted for both

### Requirement: Views end without memory
Taking a view from a cell SHALL succeed whether or not there is memory for
it. A cell or template that shares its files' tables with a copy, and for
which there is no memory for tables of its own, SHALL end, and the audit log
SHALL say why. The kernel's reserve SHALL NOT be spent on it.

#### Scenario: A view revoked with little memory left
- **WHEN** the grant of a cell with thousands of names on a view is revoked, and so those of its 200 copies, with memory left for the tables of some
- **THEN** the revocation succeeds, the others end with a record that memory lacked, and those that go on read the mount point as empty and have their own files

#### Scenario: A template loses a view with no memory left
- **WHEN** the same happens to a template that shares its files with a copy
- **THEN** the template is dropped with a record, and a cell asked of it is refused
