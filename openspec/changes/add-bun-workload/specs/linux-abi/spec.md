# linux-abi

## ADDED Requirements

### Requirement: Advice on the lowest addresses
`madvise` SHALL answer `ENOMEM` for a range that starts below the first
address a cell may map, where nothing is ever mapped.

#### Scenario: Asking whether the lowest pages are mapped
- **WHEN** a cell calls `madvise(0x1000, 4096, MADV_NORMAL)`
- **THEN** it receives `ENOMEM`

### Requirement: A program reads itself
Opening `/proc/self/exe` for reading SHALL give the file the cell was started
from, as it was then, also once its name is gone; when none is known it SHALL
fail with `ENOENT`, never give another file. Opening that file to write or
truncate it, by any name, SHALL fail with `ETXTBSY` in the cell that runs it
and change nothing for other cells.

#### Scenario: Mapping its own code
- **WHEN** a cell opens `/proc/self/exe` and maps a page of it readable and executable
- **THEN** the page holds the bytes of its executable at that offset

#### Scenario: Another file at the program's path
- **WHEN** a cell removes its executable, makes a new file at that path and opens `/proc/self/exe`
- **THEN** it reads the executable it was started from

#### Scenario: Writing over the running program
- **WHEN** a cell opens its executable with `O_WRONLY | O_TRUNC`
- **THEN** it receives `ETXTBSY`, and the file keeps its bytes

### Requirement: Limits of a program reading itself
Until snapshots record it (format version 24), `/proc/self/exe` SHALL be
`ENOENT` in a cell loaded from a file or another machine, in a cell resumed
after its executable's name was removed, and in a cell whose executable was
open for writing when it started. A descriptor of it opened before SHALL go
on working as any open file.

#### Scenario: Loaded from bytes
- **WHEN** a cell is saved to bytes, loaded, and opens `/proc/self/exe`
- **THEN** it receives `ENOENT`, whatever file its old path names

#### Scenario: Resumed in the same kernel
- **WHEN** a cell whose executable still has its name is suspended and resumed, or forked
- **THEN** it opens `/proc/self/exe` as before

### Requirement: The memory map a cell reads
`/proc/self/maps` SHALL hold the areas of the cell's memory when it is
opened, in Linux's format and address order, ending with the main thread's
stack. Its text SHALL be at most 64 KiB and count against the cell's memory.
At most 32,768 pages and holes SHALL be looked at for it, so that the call's
time is bounded; areas past either bound are left out, the stack's never.
It SHALL be read only.

#### Scenario: Bounds of the main stack
- **WHEN** the main thread of a glibc program calls `pthread_getattr_np`
- **THEN** it succeeds and the stack it names holds the thread's stack pointer

#### Scenario: More areas than fit
- **WHEN** a cell with 3,000 areas opens `/proc/self/maps`
- **THEN** the text is at most 64 KiB and its last line is the stack

#### Scenario: More pages than are looked at
- **WHEN** a cell with 200 MiB of 4 KiB pages opens `/proc/self/maps`
- **THEN** its later areas are missing and its last line is the stack

### Requirement: Part of a large page
`munmap`, `mprotect` and `mmap` with `MAP_FIXED` SHALL work on any range of
4 KiB pages, whatever page sizes the kernel gave the memory in. The pages
around the range SHALL keep their bytes and permissions, and so SHALL every
page of a fork or template that shares the memory. Without memory for the
split the call SHALL fail with `ENOMEM` and change no byte, permission or
mapping.

#### Scenario: A few pages made read only
- **WHEN** a cell maps 2 MiB and makes 16 KiB in the middle read only
- **THEN** the call succeeds, writes to the 16 KiB fault, and the rest is still writable

#### Scenario: The rest is written afterwards
- **WHEN** a cell made part of a 2 MiB page read only, was forked, and both write twenty other parts
- **THEN** that part is still read only in both

#### Scenario: Threads on other CPUs
- **WHEN** a thread writes to a part on one CPU while another unmaps it or makes it read only
- **THEN** no write succeeds once the call has returned, and writes to the rest are kept

#### Scenario: No memory for the split
- **WHEN** a cell unmaps 16 KiB of a 2 MiB page and no frame is left for the split
- **THEN** it receives `ENOMEM`, and its memory is as it was

### Requirement: Memory a cell no longer needs
`madvise` with `MADV_DONTNEED` SHALL make every page of private anonymous
memory in the range read as zero, with the permissions it had, and change
nothing for a fork, template or snapshot that shares the memory. At a page of
a private file mapping, or without memory to replace a shared page, it SHALL
fail and leave that page's bytes; pages before it may read zero already.

#### Scenario: Zeros where bytes were
- **WHEN** a cell writes 4 MiB of anonymous memory and calls `madvise(MADV_DONTNEED)` on all but its first and last 4 KiB
- **THEN** the range reads zero and can be written, and the two pages at the ends keep their bytes

#### Scenario: In a fork
- **WHEN** a cell writes memory and is forked, and the fork calls `madvise(MADV_DONTNEED)` on it
- **THEN** the fork reads zero and the cell still reads what it wrote

#### Scenario: Untouched memory in a fork
- **WHEN** a fork gives the advice on memory it shares and that reads zero already
- **THEN** the call returns 0 and the fork takes no memory

#### Scenario: A file's pages
- **WHEN** a cell maps a file privately, writes to the mapping and calls `madvise(MADV_DONTNEED)` on it
- **THEN** it receives `EINVAL` and reads what it wrote

#### Scenario: Threads on other CPUs
- **WHEN** a thread on another CPU writes to a page after a `madvise(MADV_DONTNEED)` of it returned
- **THEN** the page holds what that thread wrote

#### Scenario: Pages of a file in a resumed cell
- **WHEN** the cell was resumed from a snapshot before giving the advice on a page of a file it mapped
- **THEN** the page counts as anonymous and reads zero, until snapshots record the mark (format version 24)

#### Scenario: No memory for a page of its own
- **WHEN** a fork at its memory limit calls `madvise(MADV_DONTNEED)` on a page it shares and has no room for a copy
- **THEN** it receives `ENOMEM` and still reads what was there

#### Scenario: Ranges without pages
- **WHEN** a cell gives the advice on a reserved range of 1 GiB of which it touched two pages
- **THEN** it returns 0, those two read zero and no other page takes memory

#### Scenario: Refused ranges
- **WHEN** the start is not a multiple of 4 KiB, or the range reaches past the cell's addresses
- **THEN** the call returns `EINVAL` for the first and `ENOMEM` for the second
