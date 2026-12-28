# snapshots Specification

## Purpose
Defines suspending a cell into a snapshot, the snapshot format, and resuming
it, eagerly or lazily, with the guarantee that a resumed cell behaves as if
it had never stopped.

## Requirements

### Requirement: Suspend
The kernel SHALL suspend a live cell into a snapshot holding, for each of
its threads, its registers, FP/SIMD state, thread pointer, identifier,
clear-tid address and what it waits for (a sleep or a futex, with the time
left), and the cell's program break, mapping cursor, quotas and CPU time
used, and every mapped page with its permissions and contents.

#### Scenario: Waiting threads in a snapshot
- **WHEN** a cell with a thread blocked on a futex is suspended and resumed, and another thread then wakes the futex
- **THEN** the blocked thread wakes and the program completes as without suspension

#### Scenario: Quotas in a snapshot
- **WHEN** a cell with quotas that used some CPU time is suspended and its snapshot decoded
- **THEN** the restored cell has the same quotas and the same CPU time used

### Requirement: Memory returned on suspend
Suspending a cell SHALL return its page tables and every frame its
snapshot does not hold to the allocator; the frames of its pages SHALL
pass to the snapshot (requirement "Suspend copies no page"), and SHALL
return to the allocator when the snapshot is dropped, unless another
holder still maps them.

#### Scenario: Memory returned
- **WHEN** a cell is suspended and its snapshot is dropped
- **THEN** the free memory is what it was before the cell was spawned, plus nothing held by the cell

### Requirement: Resume
The kernel SHALL resume a snapshot as a new live cell that continues from the
exact point where it was suspended.

#### Scenario: Equivalence
- **WHEN** a cell that ends every step of its work with `sched_yield`, and sleeps in some of them, is suspended and resumed after every scheduling step until it exits
- **THEN** its complete output and exit status are identical to an uninterrupted run, and it was suspended at least once per step

### Requirement: Lazy resume
In lazy mode, the resumed cell SHALL become runnable before its pages
held as bytes are restored; each such page SHALL be restored the first
time the cell or a system call on its behalf touches it. Pages whose
frames the snapshot holds SHALL be mapped at resume, as nothing is
copied for them.

#### Scenario: Untouched pages
- **WHEN** a snapshot read from bytes is resumed lazily and the cell exits after touching only some of its pages
- **THEN** only those pages were restored, and its output is the same as with an eager resume

#### Scenario: Frames mapped at resume
- **WHEN** a snapshot taken by the kernel that holds no page as bytes is resumed lazily
- **THEN** every page is mapped before the cell runs and no page is copied

### Requirement: Snapshot format
A snapshot SHALL encode to bytes of format version 13 (11: tree state,
12: handles, 13: views) tagged with its architecture, independent of
in-memory layouts, recording which pages are write-or-execute pages and
the cell's write-or-execute ranges. Decoding SHALL accept the current
and the previous version, and reject other versions, truncated or
corrupted bytes and other architectures, naming the reason and versions.

#### Scenario: Wrong architecture
- **WHEN** a snapshot taken on one architecture is decoded on the other
- **THEN** decoding fails with an architecture error and no cell is created

#### Scenario: Deterministic encoding
- **WHEN** the same cell state is encoded twice
- **THEN** both byte sequences are identical

#### Scenario: Write-or-execute page writable and executable
- **WHEN** a page record marked write-or-execute is both writable and executable, or neither
- **THEN** decoding fails with a page error

#### Scenario: Bad ranges
- **WHEN** a snapshot's write-or-execute ranges are unaligned, empty, out of order, touching, past `USER_END` or more than 64
- **THEN** decoding fails with a ranges error

### Requirement: Files in snapshots
A snapshot SHALL contain the cell's file system, open descriptors and
working directory, and a resumed cell SHALL find them as they were.

#### Scenario: Open file across suspend
- **WHEN** a cell with a file open is suspended and resumed between two reads
- **THEN** the second read continues at the same offset with the same data

### Requirement: Threaded cells across snapshots
Suspending and resuming a multi-threaded cell SHALL be invisible to it:
each thread continues where it was, in the same scheduling order.

#### Scenario: Threads after every step
- **WHEN** a multi-threaded glibc program using mutexes and condition variables is suspended and resumed after every scheduling step until it exits
- **THEN** its complete output and exit status are identical to an uninterrupted run

### Requirement: Pipes and sockets in snapshots
A snapshot (since format version 7) SHALL contain the cell's pipes with their
data (the pipe of the host's standard input among them), its event
counters, its `epoll` instances and one record per socket
(family, type, state, address, options; for a parked listener or
connection, the boot identity of the kernel that parked it and its key
there); resuming SHALL
restore the first three as they were and the sockets as the `networking`
capability says.

#### Scenario: Pipe across suspend
- **WHEN** a cell writes into a pipe, is suspended and resumed, and reads the pipe
- **THEN** it reads the bytes written before the suspend

#### Scenario: Blocked cell across suspend
- **WHEN** a cell blocked in a system call is suspended and resumed
- **THEN** it waits in the same call again, and completes it once a descriptor is ready

#### Scenario: Parked record round trip
- **WHEN** socket records, a parked one among them, are encoded and decoded
- **THEN** the records are equal, and a truncated or out-of-range record is refused

### Requirement: Invalid socket records
A socket record whose fields are out of range SHALL make the snapshot
invalid.

#### Scenario: Out-of-range record
- **WHEN** a snapshot holds a socket record with a field out of range
- **THEN** decoding refuses it and no cell is created

### Requirement: Shared pages in snapshots
A snapshot taken by the kernel SHALL refer to each page its cell shares
with another holder (a template, a fork, a loaded image) instead of
copying it, holding a reference to its frame until the snapshot is
dropped, and no holder SHALL be able to change a frame a snapshot refers
to. Resuming SHALL map a frame the snapshot shares with another holder
again, copy-on-write if the page is writable.

#### Scenario: Suspended fork of a template
- **WHEN** a cell forked from a template that maps 2 MiB is suspended before it writes
- **THEN** its snapshot holds less than 64 KiB in the kernel heap and refers to the template's 2 MiB

#### Scenario: Template writes after a suspend
- **WHEN** a cell forked from a template is suspended, and the template's pages it referred to are written afterwards
- **THEN** the resumed cell finds its pages as they were when it was suspended, and the template finds its own writes

### Requirement: Exported snapshots stand alone
A snapshot exported to bytes SHALL hold the contents of the frames it
refers to in their place, in the snapshot format of the same version,
and decoding SHALL reject bytes that refer to a frame.

#### Scenario: Export stands alone
- **WHEN** a snapshot that refers to shared frames is exported and decoded again
- **THEN** the decoded snapshot refers to no frame and resumes to the same memory

#### Scenario: Reference from outside
- **WHEN** bytes whose page record is marked as referring to a frame are decoded
- **THEN** decoding fails with a page error

### Requirement: Write-or-execute memory across snapshots
A resumed cell SHALL find its write-or-execute pages in the state they were
in, with their contents, and its write-or-execute ranges, whose untouched
pages SHALL still come zeroed on first touch, eagerly or lazily resumed.

#### Scenario: Code across a suspend
- **WHEN** a cell that wrote and ran code in write-or-execute memory is suspended, resumed, rewrites the code and runs it, and touches a new page of its range
- **THEN** the old code runs before the rewrite and the new one after, and the new page reads as zero

### Requirement: Waits on descriptors across suspend
A snapshot SHALL record a thread waiting on descriptors (`poll`, `select`,
`epoll_wait`) as waiting, with the time its call had left, and a runnable
thread about to make such a call again with that call's time left. A
resumed cell's threads SHALL make their calls again with the time they had
left, not with their whole timeout.

#### Scenario: Time left across suspend
- **WHEN** a cell 1.5 s into a 2 s wait in `epoll_pwait` is suspended, its snapshot exported and decoded, and the cell resumed
- **THEN** the snapshot holds at most 0.5 s left for that call, and the resumed cell's call times out less than 1.5 s after the resume

#### Scenario: Waits decoded
- **WHEN** a snapshot holds a thread waiting on descriptors with a deadline, one waiting without, and a runnable one with a call's deadline kept, and it is decoded at a later time
- **THEN** the first two wait on descriptors again (the first with its time left from then), and the deadlines of the calls to make again are the first's and the third's, moved by the same time

### Requirement: Snapshot files
The exported form of a snapshot (the bytes that leave the kernel, as a
file) SHALL stand alone and end with the CRC-32C of everything before it.
Decoding SHALL check, in this order, its header (magic, version,
architecture), its checksum and then everything it holds, and SHALL refuse
a damaged or cut file with a checksum error. Page sizes are recorded per
page (4 KiB or 2 MiB, the same on both architectures); a kernel with
another format version SHALL refuse the file by its version.

#### Scenario: Damaged or cut file
- **WHEN** one byte after the header of an exported snapshot is changed, or its last byte is cut
- **THEN** decoding fails with a checksum error

#### Scenario: Errors in order
- **WHEN** an exported snapshot of another version, or of another architecture, is decoded
- **THEN** decoding fails with the version or architecture error, not a checksum error

### Requirement: Templates as files
The snapshot of a template SHALL hold its threads, memory, files and
sockets (none parked), and loaded as a template SHALL give a template:
never run, its copies starting where it was frozen, with no time kept, as
for any template.

#### Scenario: A template through bytes
- **WHEN** a cell waiting an hour in `epoll_pwait` is frozen into a template, its snapshot exported, decoded and loaded as a template, the first template dropped and two cells made from the loaded one
- **THEN** both cells time out at once and exit with 0, and every frame comes back once the loaded template is dropped

### Requirement: Snapshot checksum computed by the CPU
The kernel SHALL compute the CRC-32C of exported snapshots, and check it
when decoding, with the CPU's CRC instructions where the CPU has them
(AArch64 `CRC32C*` when `ID_AA64ISAR0_EL1` lists CRC32, x86_64 SSE4.2
`crc32` when `CPUID` lists SSE4.2), and with the portable table of
`rhizo-snapshot` otherwise. Both SHALL give the same checksum for any
bytes, so a file saved by one kernel loads in the other.

#### Scenario: Same checksum for any bytes
- **WHEN** the kernel's checksum and the portable table are computed over random bytes of every length from 0 to 63 and of about one and two pages, at every offset modulo 8
- **THEN** they are equal, and equal to the CRC-32C check value for `123456789`

#### Scenario: The function passed in is the one used
- **WHEN** a snapshot is exported with one checksum function and decoded with another that gives other values
- **THEN** decoding fails with a checksum error, and decoding with the first succeeds

### Requirement: Snapshot records decoded a word at a time
On resume, the kernel SHALL read a snapshot's state, its threads' records
and its page records a whole word per field on both architectures, also
where the kernel is built with strict alignment (AArch64), whatever the
alignment of the snapshot's bytes in memory. Every value decoded SHALL be
what the little-endian bytes at its place give, for every input, and
malformed snapshots SHALL be refused or contained as before, never a
panic.

#### Scenario: Same values as the bytes
- **WHEN** snapshots are decoded from random, tampered and well-formed bytes
- **THEN** every state word, every thread's identifier, wait, registers and deadline, and every page record's address, size, permissions and frame equal what reading the bytes one at a time gives, and no input makes decoding panic

#### Scenario: Same values at every alignment
- **WHEN** a record is read from random buffers of every length at every source offset modulo 8
- **THEN** each field equals the byte path's value at that offset, and a record that does not fit is refused, never read

#### Scenario: Lazy resume on AArch64
- **WHEN** `cell.resume_insns` is measured on AArch64 under `-icount`
- **THEN** it is at or below 2,700 instructions (5,305 before this change)

### Requirement: Snapshot upgrades
A snapshot of the previous format version SHALL decode into the current
state with the new fields at their safest defaults (egress `none`, no
handles, no views, the host choosing its place), and `rhizo snapshot
upgrade` SHALL rewrite a file of any older version, one version at a time,
into the current one; encoding SHALL write only the current version.

#### Scenario: A version-10 file
- **WHEN** a snapshot file saved by a version-10 kernel is upgraded and loaded
- **THEN** the cell resumes with egress `none`, no handles, and the limits its new parent allows

### Requirement: Tree state in snapshots
A snapshot SHALL hold the cell's limits, budget mode, CPU weight and
cap, its policy for when its parent ends, its egress policy and ceiling,
its CPU set, identifier in its domain, label, copy generation,
`MADV_WIPEONFORK` ranges and whether it may hold secrets. Resumed in the
kernel that took it, the cell SHALL come back under its parent; if the
parent ended, that policy SHALL already have applied.

#### Scenario: Policy across suspend
- **WHEN** a child with egress `model` and a 16 MiB limit is suspended and resumed
- **THEN** it is under the same parent, with the same egress and limit

### Requirement: Frames a snapshot refers to stay in the domain
A snapshot in the kernel SHALL refer instead of copying only to frames
of its cell's domain or of public objects. Moving a suspended cell to
another domain SHALL turn its other references into private frames
first.

#### Scenario: Suspended cell moved by the host
- **WHEN** a suspended fork that shares pages with its source is moved by the host into another domain and resumed
- **THEN** it reads its pages as they were, and the source's later writes to them copy nothing on the resumed cell's side

### Requirement: Handles in snapshots
A snapshot SHALL hold one record per handle (kind, rights, label, boot
identity and a key derived from a secret no snapshot holds) and the
messages queued on its endpoints. Resumed by the boot that took it, a
handle SHALL come back only if its object lives and it was not revoked;
otherwise an endpoint reads as reset and other handles are dropped.

#### Scenario: Revoked while suspended
- **WHEN** a cell holding two channel endpoints is suspended, one grant is revoked, and the cell is resumed
- **THEN** the other endpoint carries messages queued meanwhile, and the revoked one reads end of file

### Requirement: Loaded snapshots hold no authority
A snapshot loaded from bytes SHALL be placed where the host says, SHALL
get the intersection of its egress and ceiling with its new parent's and
limits that fit its new parent's free budget, and SHALL hold no handle but
those the host binds by label to objects of this kernel. A handle so bound
SHALL have the rights the host states that the file also records, `observe`
if the host states none, and a load that would bind one with no right SHALL
be refused.

#### Scenario: Forged authority
- **WHEN** a snapshot file is changed to claim egress `full`, a 4 GiB limit and handles with every right, and is loaded under a parent with egress `none`
- **THEN** the cell has egress `none`, limits within its parent's budget, and no handle

#### Scenario: Bound at load
- **WHEN** a cell holding a handle labelled `server` is saved, then loaded once without a binding and once with `rhizo load --bind server=S:message`, and each is resumed
- **THEN** the first holds no handle, and the second reaches cell `S` through `/run/rhizo/cell/server`

#### Scenario: A file that asks for more
- **WHEN** a file is changed to record every right under `server`, and is loaded once with `--bind server=S:message` and once with `--bind server=S`, and each is resumed
- **THEN** the first holds `message` on `S` and nothing else, the second `observe` and nothing else, and each `rhizo load` prints the rights the file asked for, by name, and those granted, which are the ones `rhizo grants` then lists

#### Scenario: No right left
- **WHEN** a file that records only `message` under `server` is loaded with `--bind server=S`
- **THEN** the load is refused, naming what the file asked for and what was given, and no cell is loaded

### Requirement: Suspend copies no page
Suspending a live cell SHALL capture every page it maps, other than its
wipe ranges, by referring to the page's frame instead of copying it: a
frame the cell held alone SHALL pass to the snapshot. A frame whose
reference count is full SHALL be copied instead. A snapshot of a
template, which stays alive, SHALL copy the pages the template holds
alone, as before. The size of a snapshot SHALL count the bytes it holds
in the kernel heap and the frames it refers to.

#### Scenario: Cell with 8 MiB written
- **WHEN** a cell that wrote 8 MiB of its own memory is suspended
- **THEN** its snapshot holds less than 64 KiB in the kernel heap, its size is at least 8 MiB, and no free frame was taken for its pages

#### Scenario: Wiped pages still zero
- **WHEN** a cell with a wipe range is suspended and resumed
- **THEN** the pages of the wipe range read as zeros, as before

### Requirement: Frames given back on resume
Resuming a snapshot taken by the kernel SHALL map each frame the
snapshot alone holds into the resumed cell with the page's own
permissions, without copying it, the snapshot's reference becoming the
cell's; a frame another holder shares when the cell resumes SHALL be
mapped copy-on-write. The cell's memory quota SHALL count its moved
frames while it is suspended and after it resumes.

#### Scenario: Write after resume
- **WHEN** a suspended cell is resumed and writes to a page it held alone before the suspend
- **THEN** the write takes no copy-on-write fault and no new frame

#### Scenario: Shared after the suspend
- **WHEN** a cell is suspended, a copy is made from its snapshot, the original is resumed and writes a page
- **THEN** the write is copy-on-write, and the copy reads the page as it was at the suspend

#### Scenario: Quota across suspend
- **WHEN** a cell with a memory limit is suspended and resumed eagerly
- **THEN** its memory in use after the resume counts every page it counted before the suspend, and its page tables, rebuilt, and it cannot take more than its limit allows

#### Scenario: Lazy resume of moved frames
- **WHEN** a suspended cell whose snapshot holds frames alone is resumed lazily and touches a page
- **THEN** the page comes back as the frame it was, without a copy, counted in its memory in use from that touch

#### Scenario: Moved to another domain
- **WHEN** a suspended cell whose snapshot holds frames alone is moved by the host into another domain and resumed
- **THEN** those frames are not copied, and the resumed cell reads its memory as it was

### Requirement: Incremental suspend
A second suspend of a cell resumed from a snapshot taken by the kernel
SHALL store only what the cell changed since: its heap bytes plus the
bytes of the pages it copied (its diff size) SHALL not grow with the
memory the cell left unchanged.

#### Scenario: One byte written between two suspends
- **WHEN** a cell holding 8 MiB of written memory is suspended, resumed, writes one byte and is suspended again
- **THEN** the second snapshot's diff size is below 64 KiB and its resume finds every page as written

#### Scenario: Copy of a template suspended
- **WHEN** a copy of a template that holds 8 MiB writes one byte and is suspended
- **THEN** its snapshot holds alone only the 4 KiB page written and refers to the template's frames for the rest

### Requirement: Module policy in snapshots
A snapshot (format version 14) SHALL hold the cell's module policy, and
what of its module budget is in use SHALL stay counted while it is
suspended; a snapshot loaded from bytes SHALL get its policy intersected
with what its new parent allows. A pending
module request SHALL NOT be kept.

#### Scenario: Policy across suspend
- **WHEN** an agent with a module policy and one module child is suspended and resumed
- **THEN** it has the same policy, the child counts in its budget, and a request pending at the suspend was refused

### Requirement: Pages shared with a base module
A snapshot file (format version 16) SHALL be able to record a page as the
same as a page of its base module, named by digest; it SHALL load only when that base is
loaded and published with that digest, and its pages SHALL then map the
base's frames copy-on-write.

#### Scenario: Missing base
- **WHEN** a file with base page records is decoded and no module with its base digest is loaded
- **THEN** decoding fails naming the missing base

### Requirement: CPU profile in snapshots
A snapshot SHALL record its cell's CPU profile and the feature words the
cell was allowed to see (format version 18), resolved against the host
that took it. Resuming or loading a snapshot SHALL fail, naming the
profile and the features missing, when the host lacks a recorded
feature or cannot hide what the profile hides; no cell SHALL be made,
and the cell SHALL never run with fewer features than it saw. A resumed
or loaded cell SHALL keep its profile.

#### Scenario: Loaded on a host that lacks a feature
- **WHEN** a snapshot whose recorded features include one this CPU lacks is loaded
- **THEN** the load fails with `cpu profile <name> needs <features>, which this CPU lacks` and nothing is left behind

#### Scenario: Profile across suspend, fork and templates
- **WHEN** a `baseline` cell is suspended and resumed, forked, or frozen into a template that is copied
- **THEN** every resulting cell has the `baseline` profile and sees the same features

#### Scenario: A version-17 file
- **WHEN** a snapshot file of version 17 is upgraded and loaded
- **THEN** it records the `host` profile with its features unrecorded, loads on any host as before, and its next snapshot records the features of the host it runs on

### Requirement: Format version 21
Format version 21 SHALL record the peer of a connected datagram socket
and that a stream socket was refused. A record that gives a peer to any
other socket, or the address 0.0.0.0 as one, or a refusal to one that is
not an Inet stream or is parked, SHALL be refused as corrupt. Files of
version 20 SHALL be upgraded with no peer, and a datagram socket they mark
reset, with no address, as an open one; in a version-21 file it SHALL be
refused.

#### Scenario: Upgrade from 20
- **WHEN** a version 20 file is upgraded
- **THEN** it differs only in its version and checksum, and its datagram sockets come back not connected, as version 20 resumed them

#### Scenario: Reset datagram socket in an older file
- **WHEN** a version-20 file marks a datagram socket without an address reset, and so does a version-21 file
- **THEN** the first loads with the socket open and the second is refused

### Requirement: Wiped pages in diffs
A page of a wipe range (`MADV_WIPEONFORK`) SHALL never be recorded as
unchanged since a tracked save: a diff SHALL hold it as zeros, whatever its
base holds, so that a load of the diff reads what a load of a whole save of
the same snapshot reads.

#### Scenario: A saved page marked to be wiped
- **WHEN** a cell writes a page, is saved with tracking and resumed, marks the page `MADV_WIPEONFORK` without writing it, and is suspended, saved as a diff and loaded from it
- **THEN** the loaded cell reads zeros in the page, of 4 KiB or 2 MiB, as one loaded from a whole save does

### Requirement: Only marked memory is wiped
A snapshot SHALL hold zeros for the memory in a cell's wipe ranges and the
cell's own bytes for all other memory, whatever the size of the pages that
map it.

#### Scenario: Resumed after marking part of a large page
- **WHEN** a cell marks the first 4 KiB of a split 2 MiB page `MADV_WIPEONFORK`, writes sixteen other parts of it, and is suspended and resumed
- **THEN** it reads zeros in the first 4 KiB and its own contents in the rest

### Requirement: A page not restored for lack of memory
A page of a lazily resumed cell that cannot be restored for lack of memory
SHALL stay in the snapshot whole, no part of it mapped and nothing mapped in
its place. The system call that needed it SHALL fail, and an access of the
cell's own code SHALL be a fault of the cell. Once there is memory, the page
SHALL be restored with its contents.

#### Scenario: Permissions asked while memory is short
- **WHEN** a lazily resumed cell calls `mprotect` on 2 MiB not restored yet while there is memory for a part of them only, and again once there is enough
- **THEN** the first call returns `ENOMEM`, the second succeeds, and the cell reads back what it had written

### Requirement: Addresses in snapshots
Loading a snapshot SHALL refuse one with a page or a write-or-execute range
below 64 KiB, one with a write-or-execute range in the range the kernel keeps
for model state, and one whose heap or mapping cursor no cell can have: a heap
that starts below 64 KiB, ends before it starts or grew past the start of the
mappings, or a cursor below that start or past the start of the range for model state.
The members of a bundle SHALL be held to the same.

#### Scenario: A page below 64 KiB
- **WHEN** a snapshot with a page record at 60 KiB is loaded
- **THEN** it is refused, and one with that page at 64 KiB is not

#### Scenario: A mapping cursor at 0
- **WHEN** a snapshot whose next mapping would be at address 0 is loaded
- **THEN** it is refused

### Requirement: Pages in the KV range of a file
A cell loaded from bytes SHALL have no page in the address range kept for a
suspended cell's model KV, whatever its file holds there and whether or not
the file holds handles. Those pages SHALL be mapped neither at the load nor
at a later touch, and SHALL NOT count in the memory the load asks for nor in
the cell's.

#### Scenario: A forged page
- **WHEN** a file without handles is changed to hold a page in that range, and is loaded eagerly, lazily and as a template
- **THEN** the cell's access there is a fault, as it is without the page, and the cell counts the same memory as without it

### Requirement: Bytes name no parked socket
The record of a parked socket SHALL lead to it only in the snapshot the
kernel holds of the cell suspended there. A snapshot read from bytes SHALL
name no parked socket, whatever its records say.

#### Scenario: Parked record from bytes
- **WHEN** a snapshot with a parked record is exported and decoded
- **THEN** the decoded snapshot's record has the same family, type, state, address and options, and names no parked socket

### Requirement: Large clean pages split on their first write
The first write to a clean 2 MiB page SHALL leave the rest of the page
clean: only the 4 KiB page written SHALL be saved by the next diff, and
nothing SHALL be copied by the write.

#### Scenario: One byte in a large page
- **WHEN** a cell whose state is in 2 MiB pages is saved with tracking, resumed, writes one byte and is suspended and saved as a diff
- **THEN** the diff holds one 4 KiB page of that 2 MiB page, not the whole page

#### Scenario: A large page written densely
- **WHEN** a cell saved with tracking is resumed, writes at least 256 of the 4 KiB pages of a clean 2 MiB page, is saved with tracking again and resumed
- **THEN** that 2 MiB page is mapped whole again, writable, and the next diff holds it whole

#### Scenario: A large page written in one place per save
- **WHEN** a cell saved with tracking writes one word of a 2 MiB page between each of several tracked saves
- **THEN** the page stays in 4 KiB pages and every diff holds one 4 KiB page of it

### Requirement: Unchanged read-only pages
A save with tracking SHALL also mark as unchanged every page that is
not writable and not a write-or-execute page, and a diff SHALL write
such a page as a base page record unless it changed. A change of its
permissions, its mapping or its frame SHALL make it changed. A write to
it SHALL still be refused to the cell.

#### Scenario: Program text in a diff
- **WHEN** a cell saved with tracking is resumed, sent one request and saved as a diff
- **THEN** none of its program's read-only or executable pages are in the diff

#### Scenario: Changed behind read-only permissions
- **WHEN** a cell saved with tracking makes a read-only page writable, writes it and makes it read-only again, then is saved as a diff
- **THEN** the diff holds that page, and loading it rebuilt against the base gives the cell's memory exactly

### Requirement: Tracked pages
After a save with tracking, every private writable page of the
suspended cell that is not a write-or-execute page SHALL be marked
clean. A resumed cell SHALL find its clean pages
readable and writable as before; its first write to a clean page SHALL
clear the mark without copying the page, and a copy-on-write copy SHALL
never be clean. The marks SHALL pass through any number of suspends and
resumes, and a cell never saved with tracking SHALL take no fault for
them.

#### Scenario: First write clears the mark
- **WHEN** a cell with 8 MiB is saved with tracking, resumed, writes one byte in one page and is suspended again
- **THEN** exactly one page of its snapshot is not clean, and no page was copied

#### Scenario: Untracked cells
- **WHEN** a cell never saved with tracking is resumed and writes to every page
- **THEN** it takes no fault for clean marks

### Requirement: Diff saves
A save with the diff flag SHALL name the export id of the cell's last
tracked save, and SHALL be refused if that is not its last tracked save.
It SHALL write every clean page as a base page record and copy every
other page; with tracking, it SHALL get a new export id and mark every
page clean again. A diff rebuilt against its base SHALL restore what a
whole save of the same snapshot restores.

#### Scenario: Diff of one request
- **WHEN** `agent_state` with 8 MiB is saved with tracking, resumed, sent one request, suspended and saved as a diff
- **THEN** the diff holds only the pages the request wrote, and loading it rebuilt against the first file gives the same answers as a whole save

#### Scenario: Stale base
- **WHEN** a diff save names an export id other than the cell's last tracked save
- **THEN** it is refused and nothing is sent

### Requirement: Format version 19
Format version 19 SHALL record the export id of a tracked save and the
id or base digest a diff is relative to; a diff SHALL stand alone
together with its base files, and end with its checksum like any file.
Files of version 18 SHALL be upgraded with no ids.

#### Scenario: Upgrade from 18
- **WHEN** a version 18 file is upgraded
- **THEN** it loads with no export id and no base, and restores what it restored before

### Requirement: Volumes in snapshots
A snapshot SHALL record each volume its cell holds
(label, rights, mount point, volume identity and commit), its open files
there and the waits of its threads on it, and never the volume's
contents. Resumed by the boot that took it, a cell SHALL find its
volumes and open files as they were, files removed while open included,
unless its grant was revoked meanwhile.

#### Scenario: Suspended with files open
- **WHEN** a cell with a file of a volume open at some offset, another open and removed, and a thread in `fsync` is suspended and resumed
- **THEN** it reads on from the same offset, reads the removed file, and `fsync` returns 0 once its changes are durable

### Requirement: Saved cells and their volumes
Saving a cell that holds a volume SHALL first make the volume's changes
durable. A cell loaded from bytes SHALL hold no volume unless the host
binds one to its label, with at most the rights recorded; the binding
SHALL be refused if the volume is not the one recorded or is older than
the record.

#### Scenario: Loaded in another VM
- **WHEN** a cell with a file of a volume open is saved, the VM is stopped and started, and the cell is loaded with the volume bound and resumed
- **THEN** it reads on from the same offset of the same file

#### Scenario: Loaded without its volume
- **WHEN** the same file is loaded with no binding
- **THEN** the mount point is an empty directory and the open descriptor fails with `EIO`

#### Scenario: An older volume
- **WHEN** the store is replaced with a copy made before the save and the volume is bound
- **THEN** the load is refused, naming the volume
