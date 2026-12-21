## MODIFIED Requirements

### Requirement: Memory returned on suspend
Suspending a cell SHALL return its page tables and every frame its
snapshot does not hold to the allocator; the frames of its pages SHALL
pass to the snapshot (requirement "Suspend copies no page"), and SHALL
return to the allocator when the snapshot is dropped, unless another
holder still maps them.

#### Scenario: Memory returned
- **WHEN** a cell is suspended and its snapshot is dropped
- **THEN** the free memory is what it was before the cell was spawned, plus nothing held by the cell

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

## ADDED Requirements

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
