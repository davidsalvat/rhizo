# fork Specification

## Purpose
Defines forking a cell into identical copies that share memory until they
write to it, and templates: frozen cells used as the source of forks.

## Requirements

### Requirement: Fork
The kernel SHALL create `n` children of a live cell, each with the parent's
registers, memory, program break and mapping cursor, a new identifier and
its own address space.

#### Scenario: Children continue like the parent
- **WHEN** a cell is forked into children and all of them run to their end
- **THEN** each prints what the parent prints from the fork point on, except for values derived from its identifier

### Requirement: Copy-on-write isolation
After a fork, a write by any cell SHALL be visible to that cell only,
whether done by cell code or by a system call on its behalf.

#### Scenario: Own values
- **WHEN** a parent and its children write their identifiers into the same shared pages and read them back after yielding
- **THEN** each reads its own identifier

#### Scenario: System call into a shared page
- **WHEN** a child passes a shared page as the output buffer of a system call
- **THEN** the call fills a private copy and the parent's page is unchanged

### Requirement: Fork cost independent of memory size
A copy, which stays in its source's domain, SHALL NOT copy pages or leaf
page tables; it SHALL allocate only the copy's root table. A copy the
host places in another domain SHALL first take private copies of what it
shares, public objects excepted (design D21 of `add-cell-hierarchy`).

#### Scenario: Large cell
- **WHEN** a cell with 50 MiB of memory is forked
- **THEN** exactly one page-table frame is allocated

#### Scenario: Copy placed in another domain
- **WHEN** a copy of an unpublished template holding 50 MiB is placed under a cell of another domain
- **THEN** it shares no page with the template but those of public objects, and the template's copies' later writes copy nothing on its side

### Requirement: Templates
A frozen cell SHALL not run, and spawning from it SHALL fork it.

#### Scenario: Spawn from template
- **WHEN** a cell is spawned from a template of the `hello` program
- **THEN** it prints the same output as a cell spawned from the executable

### Requirement: Files are forked copy-on-write
A forked cell SHALL start with its parent's files, descriptors and working
directory; afterwards each SHALL see only its own changes, and a fork SHALL
NOT copy file contents.

#### Scenario: Diverging files
- **WHEN** a parent and its child each write different contents to the same file after a fork
- **THEN** each reads its own contents

#### Scenario: Template files
- **WHEN** cells are spawned from a template that has files
- **THEN** each starts with those files

### Requirement: Forks carry every thread
Forking a cell and spawning from a template SHALL copy every thread of the
cell (registers, FP/SIMD state, thread pointer, identifier, clear-tid
address and what it waits for). Unlike Linux `fork`, which copies only the
calling thread, the host forks a cell from outside, so no thread is the
caller, and dropping threads would leave the locks they hold locked.

#### Scenario: Threaded children
- **WHEN** a cell whose worker threads wait on a condition variable is forked, and each copy then signals its workers
- **THEN** in every copy all workers run, and each copy prints the same output

### Requirement: Templates keep no time
In a cell spawned from a template, the sleeps of the template's threads
SHALL be over, their futex waits with a timeout SHALL have timed out, and
their waits on descriptors with a timeout (`poll`, `select`,
`epoll_wait`) SHALL have timed out: such a call SHALL return what is
ready, or nothing, without waiting again. Futex waits and waits on
descriptors without a timeout SHALL still wait.

#### Scenario: Template of a threaded program
- **WHEN** cells are spawned from a template of a multi-threaded program frozen after its warm-up
- **THEN** each runs all its threads to the same answer as a cold run

#### Scenario: Template frozen in a timed wait on descriptors
- **WHEN** a cell is spawned from a template frozen while its thread waits an hour in `epoll_pwait` on an empty `epoll` instance
- **THEN** the call returns 0 at once and the cell runs on to its exit

### Requirement: Pipes are forked copy-on-write
A forked cell SHALL start with copies of its parent's pipes (with their
data), event counters and `epoll` instances; afterwards each SHALL see only
its own reads and writes.

#### Scenario: Diverging pipe
- **WHEN** a cell with unread bytes in a pipe is forked and parent and child each read the pipe
- **THEN** both read the same bytes

### Requirement: Copy-on-write needs no free 2 MiB block
A write to a 2 MiB page shared with another cell SHALL succeed while
4 KiB frames remain, even when no whole free 2 MiB block is left.

#### Scenario: Fragmented memory
- **WHEN** a forked cell writes to a shared 2 MiB page and memory has free 4 KiB frames but no free 2 MiB block
- **THEN** the write succeeds, the cell sees its own data, and the other cell does not see the write

### Requirement: Copy-on-write without a free large frame
A write to a 2 MiB page shared copy-on-write SHALL succeed whenever memory
holds 2 MiB of free frames, contiguous or not: with no free 2 MiB block,
the writer's copy SHALL be made of small pages.

#### Scenario: Fragmented memory
- **WHEN** a cell writes to a large page it shares with its parent and no 2 MiB block is free
- **THEN** the write succeeds in a private copy made of small pages, the parent's page is unchanged, and every frame is returned when both end

### Requirement: Forks keep write-or-execute memory
A forked cell, and a cell spawned from a template, SHALL keep its parent's
write-or-execute pages, in their state, and its write-or-execute ranges;
afterwards each SHALL write and run only its own code.

#### Scenario: Diverging code
- **WHEN** a cell that runs code from a write-or-execute page is forked, and parent and children each write different code there and run it
- **THEN** each runs its own code

#### Scenario: Template of a JIT
- **WHEN** cells are spawned from a template frozen after it ran code from write-or-execute memory
- **THEN** each runs the template's code, and its own after rewriting it

### Requirement: Where copies go
A copy made by the host or an ancestor (a fork, or a spawn from a
template) SHALL be a sibling of its source in its domain, under its
parent, or where the host says, with the source's limits carved again
from that parent's
budget (all copies or none), and the source's egress policy, ceiling and
policy for when its parent ends. A copy SHALL start with no children.

#### Scenario: Fork beyond the budget
- **WHEN** a child of 16 MiB is forked into three under a parent with 40 MiB free
- **THEN** the fork is refused, no copy is made, and the parent's free budget is unchanged

### Requirement: What a copy holds
A copy SHALL hold handles derived from its source's, revoked with them,
except control handles on the source's descendants, which it SHALL NOT
hold. A channel endpoint whose peer is outside the copy SHALL read as
reset in it; a channel both of whose ends the source holds SHALL be
copied with its messages.

#### Scenario: Channel to a tool cell
- **WHEN** an agent holding a channel to a tool cell and a cell handle on it with the message right is forked
- **THEN** the copy reads end of file on the old channel, can open a new channel through its handle, and the agent's channel still works

### Requirement: Copy-on-write of a 2 MiB page copies 4 KiB
A write to a 2 MiB page that another cell, a template or a snapshot
still holds SHALL copy only the 4 KiB page written: the writer's 2 MiB
mapping SHALL become 4 KiB mappings that keep sharing the parts not
written, copy-on-write. A 2 MiB page the writer alone holds SHALL be
written in place, as SHALL a 4 KiB part of a split page that no one else
holds.

#### Scenario: One byte written by a copy
- **WHEN** a copy of a template that holds a written 2 MiB page writes one byte of it
- **THEN** the copy takes one 4 KiB frame for the page written and one for the table that splits the 2 MiB page, the template's page is unchanged, and the copy reads the template's data everywhere else in the 2 MiB

#### Scenario: Last holder
- **WHEN** every other holder of a split page ends and the remaining cell writes another part of it
- **THEN** the write goes in place, without a copy, and every frame is free again once that cell ends

### Requirement: Split page promoted back by a copy
A copy that has made a fixed number of the parts of one split 2 MiB page
its own SHALL copy the rest of that page on its next write to it and map
it as one private 2 MiB page again, when all its parts have the same
permissions and a 2 MiB block is free.

#### Scenario: Copy writing a whole 2 MiB page
- **WHEN** a copy of a template writes every 4 KiB part of a 2 MiB page the template holds
- **THEN** the copy ends up with one private 2 MiB page, the 4 KiB copies and the table it made before are returned, and the template's page is unchanged

### Requirement: Pages wiped in part stay split
A 2 MiB page SHALL never be mapped whole while a wipe range
(`MADV_WIPEONFORK`) covers part of it: a split page SHALL stay in 4 KiB
parts once a call changes the wipe ranges inside it, in the cell and in its
copies, and memory made accessible again SHALL be backed by no 2 MiB page
across the edge of a wipe range. A cell with such a page SHALL be forked
like any other.

#### Scenario: Part of a split page marked
- **WHEN** a cell splits a 2 MiB page it shares by writing in it, marks its first 4 KiB `MADV_WIPEONFORK`, writes sixteen other parts and is forked
- **THEN** the fork succeeds, its cell reads zeros in the first 4 KiB and what the source wrote in the other parts, and the source keeps all of it

#### Scenario: Page joined before it is marked
- **WHEN** a cell's page was split and mapped whole again, is shared and split once more, and its first 4 KiB are then marked
- **THEN** a fork reads zeros in the first 4 KiB only

#### Scenario: Inaccessible memory backed again
- **WHEN** a cell marks 4 KiB of its memory, makes the 2 MiB around them inaccessible, is suspended and resumed, makes them writable and writes in them
- **THEN** a copy reads zeros in the 4 KiB marked and what the source wrote elsewhere

### Requirement: Copies read their source's volumes
A copy of a cell (a fork, or a cell made from a template) SHALL keep each
volume of its source at the same path with the right to read only,
through a grant derived from the source's; its writes SHALL fail with
`EROFS`, through descriptors open for writing too. The source SHALL keep
its rights.

#### Scenario: Two copies of a writer
- **WHEN** a cell writing a file of a volume is forked and both go on writing
- **THEN** the source's writes succeed, the copy's fail with `EROFS`, and the copy reads what the source wrote

#### Scenario: Dataset in a template
- **WHEN** a template holding a volume of 1 GiB read-only is copied 100 times
- **THEN** every copy reads the volume, and together they take no more memory for its data than one
