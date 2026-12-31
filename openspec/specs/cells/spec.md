# cells Specification

## Purpose
Defines what a cell is: an isolated address space running a static Linux
program in user mode, how it is created from an executable, how it ends, and
how it is kept from the kernel and from other cells.

## Requirements

### Requirement: Spawn a cell from a static executable
The kernel SHALL create a cell from a static 64-bit ELF executable for its
architecture: map each loadable segment with its permissions, zero its
`.bss`, build a stack with `argv`, `envp` and the auxiliary vector, and start
the program at its entry point in user mode.

#### Scenario: Hello
- **WHEN** the kernel spawns the `hello` test program
- **THEN** the console shows the program's output and the cell exits with status 0

#### Scenario: Rejected executables
- **WHEN** the image is not an ELF, is for another architecture, is dynamically linked, or has a segment that is both writable and executable
- **THEN** spawning fails with an error naming the reason and no cell is created

### Requirement: Cell isolation
Cell code SHALL run without privileges and SHALL NOT be able to read, write or
execute kernel memory or any memory not mapped into its own address space.

#### Scenario: Reading kernel memory
- **WHEN** a cell reads a kernel address
- **THEN** the cell is killed with a fault report and the kernel continues

### Requirement: Cell exit
A cell SHALL end when it calls `exit` or `exit_group`, and its exit status
SHALL be reported to the kernel; its memory and page tables SHALL be returned
to the frame allocator.

#### Scenario: Exit status
- **WHEN** a cell of an executable already kept loaded calls `exit_group(3)`
- **THEN** the kernel reports exit status 3 and the free frame count returns to its value before the spawn

### Requirement: Cell state is plain data
Everything needed to resume a cell (each thread's registers, identifier,
clear-tid address and what it waits for; the address-space root, program
break and mapping cursor) SHALL be held in plain data with no pointers into
kernel memory, so it can be copied and serialized.

#### Scenario: Copying registers
- **WHEN** a cell's register state is copied bit for bit
- **THEN** the copy describes the same execution point

#### Scenario: Copying threads
- **WHEN** the thread table of a cell with blocked and runnable threads is copied
- **THEN** the copy has the same threads, in the same order, waiting for the same things

### Requirement: Large pages for large anonymous mappings
Anonymous mappings of at least 2 MiB SHALL be placed at 2 MiB-aligned
addresses and mapped with 2 MiB pages.

#### Scenario: 4 MiB mapping
- **WHEN** a cell maps 4 MiB of anonymous memory
- **THEN** the region is backed by two 2 MiB pages

### Requirement: Isolation between cells
Each cell SHALL have its own address space: the same virtual address in two
cells refers to different memory, and a cell SHALL NOT be able to read or
write memory mapped only in another cell. A fault in one cell SHALL NOT
affect any other cell.

#### Scenario: Same address, different memory
- **WHEN** two cells write different values at the same virtual address, yield to each other, and read it back
- **THEN** each reads its own value

#### Scenario: Another cell's mapping
- **WHEN** a cell touches an address that only another cell has mapped
- **THEN** it is killed with a fault report and the other cell is unaffected

### Requirement: Tagged address spaces
Switching between cells SHALL NOT flush translations of other cells when the
CPU supports address-space identifiers; a cell's translations SHALL be
removed when it ends, before its identifier is reused.

#### Scenario: Reused identifier
- **WHEN** more cells are created and ended than there are identifiers in use at once
- **THEN** every cell still sees only its own memory

### Requirement: Suspended cells use no memory but their snapshot
A suspended cell SHALL hold no frames, page tables or address-space tag; its
whole state SHALL be its snapshot.

#### Scenario: Many suspended cells
- **WHEN** 32 cells are suspended
- **THEN** no cell is live (no page table, frame or tag is held) and each snapshot can be resumed and run to completion

### Requirement: Floating-point state is per cell
Each thread of each cell SHALL have its own floating-point and SIMD
registers, kept across preemption, system calls, thread switches,
suspend/resume and fork, and never visible to another thread or cell.

#### Scenario: Two FP cells
- **WHEN** two cells hold different values in FP/SIMD registers across yields
- **THEN** each finds its own values

#### Scenario: FP across a snapshot
- **WHEN** a cell computing with FP/SIMD registers is suspended and resumed repeatedly
- **THEN** its result is the same as without suspension

#### Scenario: Two FP threads
- **WHEN** two threads of one cell hold different values in FP/SIMD registers while they take turns
- **THEN** each finds its own values

### Requirement: Memory pressure is the cell's error
When cells together exhaust memory, the kernel SHALL keep a reserve for
itself and SHALL report the shortage to the cell that asked (`ENOMEM`,
`ENOSPC`, or a fault on a page it cannot get) or to the host (`spawn`,
`fork`, `suspend` or eager `resume` fails and changes nothing). The kernel
SHALL NOT panic, and SHALL get every frame back when the cells end.

#### Scenario: Cells fill memory
- **WHEN** more cells than memory can hold each map and write 8 MiB, or write 16 MiB of files
- **THEN** some are refused, the others finish, the kernel keeps running, and once all have ended and the kept executables are dropped, free memory is what it was before

### Requirement: Thousands of idle cells
The kernel SHALL hold at least 1000 live idle cells forked from one
template at once, each costing a few pages beyond what it shares.

#### Scenario: 1000 idle cells
- **WHEN** a template of an idle cell is forked 1000 times and every child runs into its sleep
- **THEN** all 1000 are live, each costs less than 64 KiB of memory, and killing them returns all of it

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

### Requirement: The host wakes a sleeping cell
The host SHALL be able to end the sleeps of a live cell's threads and time
out their timed waits, as an event from outside the cell would; the cell
is then runnable at once. Waking a cell that does not exist SHALL report
that it does not.

#### Scenario: Woken worker
- **WHEN** the host wakes a `worker` sleeping for an hour after `ready`
- **THEN** it runs its one second of operations and exits with 0

#### Scenario: No such cell
- **WHEN** the host wakes a cell identifier that is not live
- **THEN** the call reports that no cell was woken

### Requirement: Executables from the cell's files
The kernel SHALL create a cell from a 64-bit ELF executable for its
architecture held in the cell's own files, given its path, `argv` and
`envp`: static or position independent (loaded at a fixed base),
statically or dynamically linked.

#### Scenario: Dynamic hello
- **WHEN** the host starts `/usr/bin/hello`, a C program linked dynamically with glibc, from files holding it, glibc's `ld.so` and `libc.so.6`
- **THEN** the cell prints what the same program prints on Linux, including that its auxiliary vector named an interpreter, and exits with 0

#### Scenario: No such executable
- **WHEN** the path names nothing, a directory, or a file that is not an ELF executable for the architecture
- **THEN** starting fails with an error naming the reason and no cell is created

### Requirement: Interpreters
For a dynamically linked executable the kernel SHALL also map the
interpreter its `PT_INTERP` names, from the cell's files, at the first
mapping address, and SHALL start the program at the interpreter's entry
with `AT_BASE` in the auxiliary vector next to the executable's
`AT_PHDR`, `AT_PHENT`, `AT_PHNUM` and `AT_ENTRY`.

#### Scenario: Started by its interpreter
- **WHEN** a position-independent executable naming an interpreter is started
- **THEN** its first instruction is the interpreter's entry, `AT_BASE` is where the interpreter was mapped and `AT_ENTRY` the executable's entry where it was mapped

#### Scenario: Missing interpreter
- **WHEN** the executable names an interpreter the cell's files do not hold
- **THEN** starting fails with an interpreter error, no cell is created and no frame is kept

### Requirement: Segments mapped from file pages
The kernel SHALL map an executable's and an interpreter's segments from
their files' pages: whole pages of a segment's file part are the file's,
the page where the file part ends and `.bss` begins is a copy with the
`.bss` zeroed, and pages of `.bss` alone are zeroed.

#### Scenario: Data followed by .bss
- **WHEN** a segment's file part ends inside a page where the file holds other bytes after it
- **THEN** the segment's `.bss` reads as zero in that page and the pages after it

### Requirement: File pages shared between cells
The kernel SHALL keep each file page it maps into a cell in one frame, by
the identity of its contents, and SHALL map that frame into every mapping
of the same bytes, in any cell, read-only; a write SHALL go to a private
copy. A page whose file changed SHALL NOT be mapped for the new contents.
Kept pages SHALL belong to the kernel, be taken like a cell's memory
(never from its reserve) and, if unmapped or held by no file, be dropped
with the kept executables before memory is refused to any cell.

#### Scenario: Two cells of one program
- **WHEN** two cells of the same dynamically linked program are started from the same files
- **THEN** their interpreter's code is the same frame in both, and each sees only its own writes to its data

#### Scenario: A file written after it was mapped
- **WHEN** a cell writes a file whose pages are kept and then maps it
- **THEN** the new mapping holds the new bytes and the earlier mappings the old ones

#### Scenario: Kept pages give way
- **WHEN** dynamically linked cells have ended and the kept executables and pages are dropped
- **THEN** free memory and the kernel heap are what they were before the cells started

### Requirement: Dynamically linked cells are plain data
A cell started from its files SHALL be suspended, resumed, forked and
frozen as a template like any other: a snapshot SHALL hold the contents of
every mapped page, so it resumes without the pages kept for the files, and
forks and cells from a template SHALL share every page copy-on-write.

#### Scenario: Suspend, resume, fork and template
- **WHEN** the dynamic `hello` has printed `ready`, is suspended, resumed from the snapshot's bytes and forked twice, and another is frozen at `ready` and two cells are spawned from it
- **THEN** every one of them finishes the program, printing its last line, and exits with 0

### Requirement: Large pages for executables
When the kernel loads an executable, every 2 MiB-aligned 2 MiB piece that
lies wholly inside one segment SHALL be mapped with a 2 MiB page when a
2 MiB frame is free, with the segment's permissions and contents; the rest
of each segment SHALL be mapped with 4 KiB pages, and nothing outside the
segments SHALL be mapped.

#### Scenario: A segment with whole 2 MiB pieces
- **WHEN** an executable whose code segment covers two whole 2 MiB-aligned pieces is loaded
- **THEN** those pieces are backed by 2 MiB pages, the rest of the segment by 4 KiB pages, and every byte reads as in the file

#### Scenario: No 2 MiB frame free
- **WHEN** no 2 MiB frame is free while such an executable is loaded
- **THEN** it is loaded with 4 KiB pages only and runs the same

### Requirement: No cell evicts the pages another maps
No cell SHALL make the kernel drop a kept file page that a mapping uses
and a file holds. When the kept pages reach their limit, the kernel SHALL
drop only pages no file holds any more, and a page it has no room for
SHALL be a copy of the mapping cell's own, counted in its memory quota.

#### Scenario: A full cache
- **WHEN** one cell maps a kept page and another maps more pages of its own files than the kept pages' limit
- **THEN** the first cell's page stays kept, and the pages past the limit are the second cell's own copies

#### Scenario: Memory pressure from another cell
- **WHEN** a cell maps a page of its file, and another cell takes memory until it is refused
- **THEN** the first cell's page stays kept

### Requirement: A new cell maps only the stack it starts with
A new cell's stack SHALL start with exactly the pages its initial stack
(strings, `argv`, `envp`, the auxiliary vector) takes mapped: one page for
a program with short arguments; the rest grows on demand. An initial stack
that does not fit in 64 KiB SHALL be refused before any of its pages is
mapped.

#### Scenario: Only the stack pages the arguments take
- **WHEN** the kernel spawns the same program with short arguments, with arguments that end one page lower and with arguments that end two pages lower
- **THEN** the second and third cells are charged exactly one and two frames more than the first

#### Scenario: Arguments over several pages
- **WHEN** a program is started with arguments and an environment that span several pages
- **THEN** it reads every string, pointer and auxiliary-vector entry as on Linux, and only the pages from its initial stack pointer to the top of the stack are mapped

#### Scenario: Arguments too large
- **WHEN** the initial stack would take more than 64 KiB
- **THEN** the spawn fails as out of memory and no page of the stack is mapped

### Requirement: Program headers read a word at a time
When it validates an executable, the kernel SHALL read the fields of each
ELF program header a whole word per field on both architectures, also
where it is built with strict alignment (AArch64), whatever the alignment
of the file in memory. The image or error a file parses to SHALL be the
same as reading its bytes one at a time gives, for every input.

#### Scenario: Same result at every alignment
- **WHEN** valid and hostile ELF files, truncated anywhere and with random program-header counts, are parsed from all eight alignments in memory
- **THEN** each parses to the same image or the same error at every alignment, and none makes parsing panic

#### Scenario: Spawn on AArch64
- **WHEN** `cell.spawn_insns` is measured on AArch64 under `-icount`
- **THEN** it is lower than the 7,010 instructions measured before this change

### Requirement: The place of a fifth executable
A fifth executable to keep SHALL take the place of the least recently
spawned of those a shortage of memory would drop, or of the least recently
spawned if there is none.

#### Scenario: More executables than are kept
- **WHEN** two cells of an executable are live, five other executables are spawned and end, and one of the two cells moves into the other's domain with no memory free for cells
- **THEN** the move succeeds, as the pages they share are still public

### Requirement: Identifiers are never used twice
The kernel SHALL NOT give a cell or a domain an identifier that another one
had since the kernel started. When none is left it SHALL refuse to make or
move cells, as when memory runs out, and SHALL still let the live ones run
and end, promoting the children of those that end where asked.

#### Scenario: No identifier left
- **WHEN** the last identifier for a cell was given, and the host spawns, forks, resumes and moves cells
- **THEN** each is refused, and a parent that ends still promotes its children, each to a domain with an identifier of its own

### Requirement: A cell leaves the host identifiers
Once half of the identifiers were given, the kernel SHALL refuse what a
cell asks for that takes one, a child, a module or a move to a root, with
`EDQUOT`, and SHALL go on making and moving cells for the host.

#### Scenario: Past the half
- **WHEN** 2^31 identifiers were given, and a cell with the right to spawn asks for a child
- **THEN** it is refused with `EDQUOT`, and the host still spawns, forks, resumes and moves cells

### Requirement: A domain leaves identifiers to the others
What the cells of a domain ask for that takes an identifier SHALL be
counted, and refused with `EDQUOT` once the count is a sixteenth of what is
left of the first half of the identifiers at that moment. A domain that comes
out of another, by promotion, as a parent ends or by a move of the host,
SHALL go on with the same count, and so SHALL a cell resumed in its domain. A
root the host makes or loads from a file SHALL start one of its own.

#### Scenario: One domain asks for all it can
- **WHEN** a cell makes and ends children until it is refused
- **THEN** a cell of another root still gets a child, and the host still copies cells of the refused domain

#### Scenario: Promoting children gives no more
- **WHEN** a cell promoted a child with the right to spawn, was then refused, and the promoted cell asks for a child
- **THEN** the promoted cell is refused too

#### Scenario: Suspending gives no more
- **WHEN** a refused cell is suspended and resumed, and asks again
- **THEN** it is refused

### Requirement: Identifiers running out are told in time
Each refusal under "A domain leaves identifiers to the others" SHALL leave an
audit record, folded as other denials. When three quarters of the first half
were given, the next request of a cell that takes one SHALL leave one record,
once since the kernel started, that names a living root whose count is the
highest and that count.

#### Scenario: Three quarters used
- **WHEN** three quarters of the first half were given, and two cells ask for children
- **THEN** there is one record of it, and it names the root that asked for most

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
