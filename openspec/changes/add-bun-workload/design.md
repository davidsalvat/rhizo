# Design

Found by running the demo, compiled with `bun compile --trim`, in place of
Node.js in `ktest-node` (x86_64, QEMU), with throwaway changes for each
piece. With all of them that suite passed, and so it did with the JIT.

## D1. Segments

`Image` keeps 8 segments in place, as before, and the rest in a vector that
grows by one checked segment at a time, to 120 more (5 KiB). Nothing is
allocated from a number the file claims, and a program with 8 or fewer
allocates nothing. A single array of 128 would be simpler, but each static
spawn parses its image, and would clear and copy 6 KiB.

The vector is filled by a cold function out of line, and a walk of the first
8 stops at the first empty place. So a small program pays nothing for the
rest: `cell.spawn_insns` on x86_64 is 8,383, against 8,437 before the change.

A compiled program's headers end past its first page (byte 4848 for the
demo's 73 headers). When the first page does not hold them, the first two are
copied, at most 8 KiB, and parsed again; no more is read, whatever the file
says.

## D2. The lowest pages

Before it runs compiled code, Bun asks with `madvise(MADV_NORMAL)` whether
its lowest pages are unmapped, and refuses to run when they may not be.
`madvise` ignored advice whatever the address. Nothing is ever mapped below
a cell's first address, so there it answers `ENOMEM`, as Linux does. Other
unmapped addresses still answer 0: finding them costs a walk of the range.

## D3. `/proc/self/exe` and `/proc/self/maps`

Bun maps its compiled code from `/proc/self/exe`, and glibc reads the main
thread's stack from `/proc/self/maps`; without it Bun aborts. The kernel
answers both, so that nobody has to pack them: these two absolute names, and
only when opened. They come from the cell's own state, with nothing of the
host or of another cell, and hide whatever the cell's tree has there.

**`exe`** is the file the cell was started from, by its inode, not its path.
The cell's tables hold it as an open file, so it stays when its name goes and
its blocks are counted once.

- Its bytes cannot change: opening it to write or to empty it is `ETXTBSY`,
  as on Linux, by any name. There are no links and no `truncate` by path, so
  opening is the only way. The host's own write to it (`rhizo` writing a
  file into the cell) fails the same way; files are put before the start.
- A program that a descriptor may write to when the cell starts has no
  `exe`. Files of a live view cannot be started, so no other cell can
  write a program.
- A fork and a template's copy have tables of their own. Each keeps its
  `exe` and its refusal, and none affects another's writes.
- A cell started from files that many share copies none of their tables: the
  number waits beside them until the cell's first change.
- A snapshot's format cannot name the file. The kernel keeps its number
  beside a snapshot it holds, never in the bytes. So a cell loaded from bytes,
  or resumed after the program's name went, has none: `ENOENT`, never the
  file now at the old path. Snapshot version 24 records it per process.

**`maps`** is the layout the cell has: its mapped pages, joined where the
permissions are the same, its write-or-execute ranges whole, and its stack.
The text is at most 64 KiB (some 1,300 lines) and counts against the cell's
memory. The walk stops once the text is full or it has looked at 32 Ki pages
and holes, 128 MiB of 4 KiB pages: a cell chooses how many pages it has, and
the call is not cut. A look took at most 139 instructions on x86_64 and 104 on
AArch64, lines included. The stack is found by a walk of its own 8 MiB, so
its line is always there. With those 2,048 looks the whole call takes at most
4.9 M and 3.6 M instructions: 1.6 ms at 3 per nanosecond, under 5 ms at one. An
open descriptor keeps the text it had. Offsets, devices and file names read
as an anonymous area's. Left out are addresses reserved with `PROT_NONE` and,
in a cell just resumed, pages it has not touched yet.

All else under `/proc` stays absent. Bun also looks for `statm`, `cgroup`,
`personality`, `attr/current` and names under `/proc/sys` and `/sys`, and
goes on without them.

## D4. Less memory at start

By default Bun makes about 1 GiB writable inside a 32 GiB reservation, and
the kernel backs writable anonymous memory at once: in a 1 GiB VM the call
fails and Bun aborts. Bun's own settings ask for less, so the tests set:

- `MIMALLOC_ARENA_EAGER_COMMIT=0`: the allocator's 1 GiB arena is reserved
  and made writable in parts;
- `BUN_JSC_structureHeapSizeInKB=8192`, instead of 4 GiB;
- `BUN_JSC_markedBlockCageSizeInMB=64`, which bounds the JavaScript heap's
  blocks.

On Linux the demo then prints the same, and its writable mappings of 4 MiB
or more add up to some 100 MiB. Backing such memory on first touch, so that
no setting is needed, is a later change: it is cell state, with a snapshot
version. Write-or-execute ranges are backed on first touch already but may
not stand in for it: a cell could run memory it never asked to execute.

## D5. Builds

npm's `@oven/bun-linux-x64` 1.5.0, pinned by hash. The normal build runs
although cells have no AVX. AArch64 is frozen (`freeze-aarch64`): its build is
not pinned, and there the step says that it did not run.

`bun compile` refuses to build for another platform, so `xtask` compiles the
demo only on an x86_64 Linux host. No two builds of one script are the same
bytes (each has a build id), so `xtask` keeps the first one of each text of the
script: otherwise every run would build the kernels again.

The test kernel holds the compiled program and Bun itself, the benchmark
kernel the compiled program only. No other kernel holds either: outside tests a
runtime is an image (`rhizo run --image`), not part of the kernel.

## D6. Part of a 2 MiB page

A compiled program makes 16 KiB of its memory read only. The kernel gave that
memory in 2 MiB pages and refused to change part of one with `EINVAL`; on
Linux page sizes do not show. `munmap`, `mprotect` and `mmap` with `MAP_FIXED`
now split such a page into 512 pages of 4 KiB first, then work as before.

- **Before anything changes.** Only the pages at the two ends of a range can
  lie partly outside it, so a call splits at most two. Each split takes one
  table, counted to the cell, and asks for it first. Without it the call is
  `ENOMEM`: no byte, permission or mapping has changed, though the page at
  the start may be split already, which a cell cannot see.
- **Permissions never widen.** The 512 entries have the whole page's frame,
  permissions and marks (copy-on-write, write-or-execute, clean, kept). The
  large entry goes invalid, its 2 MiB are flushed on every CPU that runs the
  cell, then the table takes its place. A thread that touches the page
  meanwhile faults and waits for the cell's lock. The parts then change as
  any 4 KiB page does, flushed before the call returns, and a frame is given
  back only after its flush.
- **Never whole again over a change.** The new table carries the count that
  `promote` leaves alone (`COPIES_FULL`), which a fork copies with the table.
  Where the count is lost, in a template's copy or a resume, a page is made
  whole only if its 512 parts are all present with the same permissions.
- **Shared pages.** A fork or template that holds the page keeps it whole,
  with its bytes and permissions. The frames are then counted one by one, so
  each goes back, and counts back against the limit, once: with its
  `munmap` or at the end of its last holder.
- **A call that goes on.** A cut call (change `bound-long-calls`) looks at
  its ends again each turn, since the cell may have been resumed between two
  turns with the page at the end whole.
- **Time.** One split takes 4,907 instructions on x86_64 and 3,440 on
  AArch64, 8,704 and 8,000 when a fork shares the page. The kernel's first
  split of all adds some 100,000: its list of split pages grows, as it did
  for copy-on-write. An `mprotect` of 2 MiB across two pages, both splits
  included, takes 61,289 and 53,904. All are far below the 1.5 M between two
  looks of `bound-long-calls`.

The wipe marks still refuse part of a whole 2 MiB page.

## D7. A mark on the pages of a file

`madvise(MADV_DONTNEED)` was ignored and answered 0, so private anonymous
memory kept its bytes where Linux gives zeros. They were the cell's own bytes,
never another's. Bun relies on the zeros: its allocator takes such memory for
zeroed when the call succeeds. On Linux with every `madvise` made to do
nothing, Bun 1.5.0 gave out new `Uint8Array`s and `Buffer.alloc`s with old
bytes in them, then crashed, in a test that allocates and frees much. The demo
never gives this advice and ran as usual. The call is answered as on Linux
since task 2.5 (D8).

On Linux the same advice on a private *file* mapping brings back the file's
bytes, which the kernel no longer has at hand once the cell wrote to the page.
Zeros there would be wrong in silence, so the call must know such a page. It
could not: a page copied on write looks like any other page of the cell.

- **One bit of the entry.** The mark means "came from a file, private". It is
  bit 53 on x86_64, ignored in a leaf (Intel SDM 3A, 4.5), and bit 63 on
  AArch64, "reserved for software use" in a stage 1 block or page descriptor
  in the Non-secure state and the Realm EL1&0 regime, and ignored in the
  Secure state (Arm ARM, DDI 0487 M.a.a, D8.3.1.2). The four software bits 55
  to 58 were taken, and 59 to 62 can have a meaning. The build fails if the
  bit meets another in use.
- **Set where pages are mapped**: `mmap` of a file, and the pages of an
  executable that hold bytes of its file. Those of `.bss` alone are
  anonymous. In a statically linked program a 2 MiB page with some of the
  file's bytes is marked whole.
- **Kept without work.** Forks, templates, parking and copies on write copy
  the entry as a word. Where an entry is built again from its flags, on a
  split, a join or a change of permissions, the bit is taken from the old
  entry. `promote` compares it over the 512 parts, so parts that differ in it
  are not joined.
- **Not one of the page flags.** As one of them, every page mapped and every
  walk paid for it: resuming a cell took 3 % more instructions. It is a bit
  of the entry that only mapping a file sets and only who asks reads.
- **Cleared by replacement.** Anonymous memory is mapped without it.

A list of file ranges beside the write-or-execute ranges was the other way: it
needs a bound, a cell past it needs an answer, and each `mmap` and `munmap`
of a library would change it.

### Known limit: resumed cells

A snapshot has no place for the mark until version 24, so the pages of a cell
resumed from one count as anonymous: `MADV_DONTNEED` gives zeros there where
Linux gives the file's bytes. Task 2.6 takes the limit away.

## D8. `MADV_DONTNEED`

The call goes over the range page by page, in the parts and turns of
`bound-long-calls`, and stops at the first page it cannot answer for.

- **A page of the cell alone is zeroed where it is.** The kernel backs
  writable memory at once (D4), so a page given back would have to be mapped
  again before the call returns; and taking no memory, the call cannot fail
  for want of it.
- **A page others hold too** (a fork, a template, a snapshot) is replaced by a
  new zeroed one, which is asked for before the old one goes. Without memory
  the call is `ENOMEM` and that page keeps its bytes. For a 2 MiB page it then
  tries 4 KiB parts, as a write does.
- **Shared memory that reads zero already is left as it is**, found by reading
  it through the tables as they are: a fork that never touched the memory
  keeps sharing it, tables included, and no 2 MiB page is split. glibc gives
  this advice on the stack of a thread that ends, 8 MiB by default, nearly all
  of it untouched; without this rule such a thread took 2,048 frames in a fork.
  A page the cell may write now is its own: zeroed without looking, as reading
  it takes no less time than writing it.
- **Permissions stay, marks go.** A page that only reads stays so. The marks
  of a tracked save go: the page changed. A write-or-execute page is writing
  afterwards, so that the CPU's instruction cache is made to follow before the
  cell runs it again.
- **Part of a 2 MiB page** is zeroed alone in a page the cell may write; any
  other is split first (D6), if the part does not read zero.
- **A page of a file is refused** with `EINVAL` and keeps its bytes. Pages of
  the range before it read zero already; on Linux too, a call that fails may
  have worked on part of its range.
- **Addresses with no page** answer 0 and stay so: reserved ones, a
  write-or-execute range not touched yet, the stack still to grow. An address
  never mapped is `ENOMEM` on Linux; telling it from a reserved one needs a
  list of areas the kernel does not keep.
- **Pages still in a snapshot** (lazy resume) are brought in, then zeroed.

**What it does not do is give memory back.** On Linux the advice frees the
pages; here a cell holds as much as before, and one that shared the pages
holds more. That comes with backing on first touch (D4). The price is time:
the call writes the whole range, or reads it, where Linux only frees the pages
in use. Each thread that ends on glibc's default stack pays it, for 8 MiB: an
estimated half a millisecond on a real CPU (writing 8 MiB took 0.41 ms and
reading it 0.50 ms on the development machine, outside the kernel). On the
benchmarks' machines a warm turn of Node.js, which ends five threads, took 1.4
to 2.1 ms more, 27 to 35 %; `mark-zero-pages` takes most of it back. A program
that reads old bytes where Linux gives zeros is wrong, and that is not kept for
this cost. Backing on first touch (D4) takes it away, and brings the metric
that shows it.

A cell and its fork share a stack, and one of them runs twenty threads on it,
one after another; one run each, under emulation:

| | Frames taken | Time per thread |
|---|---|---|
| Advice ignored | 18 | 0.7 ms |
| Every page zeroed | 2,065 | 7.1 ms |
| Shared pages read first | 19 | 15.7 ms |

A cell that was never forked takes no frames and 4.2 ms per thread.

The CPU's dirty bit alone cannot say which pages were never written. The
kernel writes to a cell's memory through its own mapping, a resume and a copy
on write fill pages, and entries are changed by a read and a write while other
threads of the cell run, which can lose a bit the CPU sets in between.

`MADV_FREE` stays ignored: Linux also lets such memory keep its bytes.

## D9. Beside a Firecracker VM for each copy

The compiled demo, warmed once, then copied. On one side Firecracker restores
a snapshot of a VM with the program in it for each copy; on the other Rhizo
forks a cell, in a kernel that itself runs in a Firecracker VM with 1 CPU
(runs 52814489926 and 52818565953, GitHub's machines).

**These figures were taken while an idle Bun kept its CPU busy.** The change
`report-edges-once` ended that. Those with several live copies are to be
measured again, and a demo that compares the two must use the new ones.

Memory for each copy after 10 s, in MiB. Rhizo's is without what there is once
in a VM, the warm cell of some 95 MiB and the kernel:

| Copies | Firecracker | Rhizo | Rhizo without the rule of `cow-groups` |
|---|---|---|---|
| 1 | 36 to 37 | 8.4 to 9.3 | 4.1 to 4.6 |
| 10 | 7.2 to 7.9 | 6.9 to 8.7 | 3.5 to 4.0 |
| 100 | 4.8 to 5.0 | 6.9 to 8.7 | 3.5 to 4.0 |

So at 100 copies each takes more memory in Rhizo than in Firecracker. The rule
of `cow-groups` maps a 2 MiB page whole at its sixth write, and this program
writes that many groups in pages it does not fill.

Time until all copies answered:

| | EPYC 9V45 | EPYC 7763 |
|---|---|---|
| 1 copy, Firecracker | 47 to 49 ms | 108 to 110 ms |
| 1 copy, Rhizo | 2.0 to 2.4 ms | 2.9 to 3.1 ms |
| 100 copies, Firecracker one by one | 5.1 to 5.4 s | 11.2 to 11.5 s |
| 100 copies, Firecracker at its best, 4 or 8 at once | 2.4 s | 3.6 s |
| 100 copies, Rhizo, the first time in the VM | 1.8 to 1.9 s | 2.1 to 2.3 s |
| 100 copies, Rhizo, in memory the VM used before | 0.14 to 0.21 s | 0.25 to 0.27 s |

The first time costs more because the host backs the VM's memory then. That is
likely, as the same 100 copies took 0.34 to 0.37 s the first time in QEMU on a
Xeon 6975P-C, but which pages each host gave is not measured. Without the rule
of `cow-groups` the first 100 take 1.2 to 1.3 s in a run where they took 2.4 to
2.6 s with it, and `workload.fork_touch_us` goes from 5 to 8.5 ms up to 11 to
16 ms.

## D10. Noted: a published file is in memory twice

A file of a published image that programs map is held twice: as blocks of the
file system and as pages of the page cache. If a mapping took the block's own
page, one copy would do. **These figures are calculated from page counts, not
measured:**

| | Saved once in a VM |
|---|---|
| Bun as the tools of a chat (`add-chat-tools` D3) | 173 MiB of 402 |
| Node.js, once it is published | about 108 MiB (27,654 pages) |

It needs blocks that have a heap page of their own first. The page cache's
entry would then keep the block until the file is withdrawn and the last
mapping gone. It is not part of this change.
