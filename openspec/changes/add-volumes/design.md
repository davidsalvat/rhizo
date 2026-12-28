# Design

## Context

What this builds on:

- `rhizo-fs`: a tree is a `Tables`. A live view shares a `Volume`, a
  `Tables` behind a lock the kernel gives. A description opened through a
  view holds one of the volume's own descriptors.
- `kernel/src/cell/views.rs`: a live view is `Object::View` of the grant
  table, with `READ` and `WRITE`, the exposure check, revocation and a
  handle record in snapshots.
- `rhizo-virtio`: both transports, the split queue, drivers that poll.
- `kernel/src/cell/transfer.rs`: `poll_wire`, called by the host's loop
  once a time is due; an idle CPU waits no longer than the wire asks.
- `Wait::Io`: a thread that must wait goes back to its system-call
  instruction and makes the call again when woken.

Rules followed throughout: core logic reads no clock and touches no
device (rule 2); state of a cell is plain data (rule 6); a cell without a
volume runs the code it runs today.

## D1. One disk, divided by the kernel

`rhizo up --store FILE` attaches one virtio-blk disk. The kernel keeps a
table of volumes on it; each has a **contiguous region of its own**.

- Volumes can be made and removed while the VM runs, on every VMM.
- Volumes share no allocator. How full one is cannot be seen from
  another, and damage in one region cannot reach another.
- The file is sparse, so its size (64 GiB unless given) costs nothing
  until written.

The host's file is opened by the VMM only. `rhizo up` holds a lock on it
for the life of the VM, so two VMs never write one store.

Alternatives:

- **A disk per volume.** Rejected: Firecracker takes its disks before
  boot, and `microvm` has few virtio-mmio slots, so volumes could not be
  made at run time.
- **A shared pool of blocks.** Rejected: "no space" in one domain would
  depend on another's writes, a storage channel; every volume would have
  to be read to know what is free. The cost of regions is that freed ones
  can fragment the store: a new volume needs one hole large enough.
- **A host folder over virtio-fs, or a file server on the host.**
  Rejected: Firecracker has no virtio-fs; it puts a daemon and the host's
  file system behind every call.

## D2. Format on disk

Blocks of 4 KiB; integers little endian; every record carries a CRC-32C.

**Store.** The first four blocks are two slots of the volume table, each a
header (blocks 0 and 1) and its entries (blocks 2 and 3). A header holds
magic, version, generation, store identity (16 random bytes), how many
entries there are and their CRC. An entry, of at most 32, holds name,
volume identity (16 random bytes), start, size, files and cache, and its
room: the size and files it may grow to (`grow-volumes` D1). The slot
of the highest generation counts. A change writes the other slot: the
entries, a flush, the header, a flush. The table is written once more, the
same way, each time it is read (`grow-volumes` D3).

**Volume region.**

| Part | Size | Holds |
|---|---|---|
| Header slots 0 and 1 | 2 blocks | magic, version, generation |
| Log 0 and log 1 | fixed at creation | records of commits |
| Data | the volume's size, plus its cache's size | file blocks |

The header slot with the highest generation `g` is slot `g % 2`, and the
volume's state is what log `g % 2` says.

**Damaged or interrupted.** A disk writes a sector of 512 bytes whole or
not at all, but a power loss can leave some sectors of a block old and
some new.

- A header, of the table or of a volume, says all it says in its first
  sector, so it is the old one or the new one. One that is neither is
  damage. The store, or the volume, is refused: the other slot is older,
  and taking it could undo what was acknowledged.
- The table's entries take up to seven sectors. Those of the header that
  counts were flushed before it was written: if they do not match its CRC
  that is damage too. Those of the older header may be a write that was
  cut, so nobody looks at them.
- The first table of a store has no entries, so its entries block is zero
  before and after: until its header is written the store is unused.

A refusal says which slot of the table or of which volume it is about,
and that nothing was written.

**Log.** A sequence of commits. Each holds changes to the tree: a file or
directory made or freed, a name added or removed, a file's size, and runs
of blocks (`file, first block, first disk block, count`) with the CRC of
each block written by this commit. A log is twice the largest encoding
the volume's size and files allow. Every block of a record carries the
generation, the commit's number, its place in the record and the CRC of
the block before it in the log, and its own CRC is combined with the
volume's identity. So a block counts only after exactly the blocks it was
written after: nothing an earlier use of the log, a dropped commit or a
removed volume left there is taken for current.

**A full log.** When a commit's record has no room left, the whole tree
as of that commit is its record, in the other log. Then a flush, the
header slot of generation `g + 1`, a flush. Reads go on meanwhile; calls
that change the volume wait until the tree was read. A tree takes at most
half a log, so this comes at most once for as many bytes of records as the
tree has. The tree is read a bounded piece at a time, as the disk takes
it.

Measured with the library alone, in a release build on an x86_64 host
that other work shared, with a disk in memory that answers at once, so
without the disk's own time (names of 16 and of 200 bytes):

| Files | Tree to write | CPU time | Longest call | Attach, CPU time |
|---|---|---|---|---|
| 8,192 (default) | 0.3 to 1.9 MB | 1 to 5 ms | 0.1 to 4 ms | 10 to 20 ms |
| 1,048,576 | 42 to 241 MB | 0.2 to 0.35 s | 2 to 3 ms | 0.8 to 1.5 s |

So changes wait for milliseconds with the default.

**The most files: 32,768.** Three steps are single calls that hold a CPU:
the check of the tree at the end of an attach, its handover right after,
and freeing it at a detach. The boot CPU makes them between two polls of
the network card, so their time is delay for every cell. Best of five, on
the same kind of host, flat directories (deeper trees took less):

| Files | Check | Handover | Detach |
|---|---|---|---|
| 16,384 | 0.6 to 0.7 ms | 1.3 to 2.0 ms | 1.8 to 2.9 ms |
| **32,768** | 1.4 to 1.7 ms | 3.0 to 4.4 ms | 4.7 to 6.4 ms |
| 65,536 | 3.3 to 3.7 ms | 6.8 to 11.1 ms | 9.6 to 17.9 ms |
| 131,072 | 6.6 to 7.0 ms | 14.9 to 22.3 ms | 23.7 to 38.0 ms |

The check and the handover are one step of the poll: with 32,768 files
the longest step is 6.1 ms, and the longest call 6.4 ms. With 65,536 they
are 15 and 18 ms, longer than a time slice (10 ms).
More files need the three cut into pieces.

The first use of a store whose first four blocks are all zero writes an
empty table. Anything else that is not a valid table is refused, never
overwritten. A later format ships with the step from the one before it,
as snapshots do.

Alternatives:

- **An existing format** (ext4, FAT). Rejected: ext4 is large and its
  reference code is GPL; FAT has no crash consistency.
- **A copy-on-write B-tree** with metadata read on demand. It would allow
  millions of files and cheap clones. Rejected for now: every name
  operation could wait on the disk half way, so each would need writing
  again. D5 bounds what names in memory cost.
- **Writing the tree beside the commits**, from a copy, so that no call
  waits. Rejected: the copy takes the memory of the names and maps again
  (16 MiB with the most files), set aside for the life of the volume, to
  save a rare wait.
- **A file per volume holding a snapshot of its tree** (today's codec).
  Rejected: every `fsync` would write the whole tree.

## D3. The driver

`rhizo_virtio::blk`: one request queue with 64 entries, 16 requests at
once, each up to 64 KiB, in buffers of the driver's own (1 MiB, one
contiguous run, taken when the disk is first used). `submit` starts a
read, write or flush and returns its tag, or nothing if all are in use;
`poll` hands over the finished ones. **Neither ever waits.**

- The kernel gives each request 30 s. After that it calls `lose`: every
  request in flight fails, nothing more is sent, and the buffers are
  never used again, as the device may still write to them.
- `VIRTIO_BLK_F_FLUSH` is required: without it the kernel could not
  promise what `fsync` says. A read-only disk is refused too.
- Own buffers cost one copy of 4 KiB per block, against a VM exit per
  request. In exchange the device never sees memory of a cell or of the
  cache, and a lost device keeps 1 MiB, not cache pages.

The disk is looked for at the first volume request, not at boot, so boot
does not change. `kernel/src/disk.rs` finds it as `wire.rs` finds the
card, with two differences. Where the kernel gives PCI devices their
addresses (QEMU `virt`), the disk's come from the second half of the
window, as the card has the start. Cells may exist by then, and x86_64
cell roots hold a copy of the kernel's top-level entries: registers under
an entry the kernel did not have are refused, with a line on the console.
`poll_wire_due` also polls the disk and answers "soon" while requests are
in flight; while cells run, the loop's compare against `wire_due` stays
the only test.

As built in 3.1, an idle boot CPU polled the disk only if a cell waited on
a descriptor: with cells that only slept, answers were seen at their next
deadline. Since 3.2 it reads the disk's flag before it waits
(`Host::wait_or_poll`): while the flag is up it polls whatever the cells
wait for, and after the last answer the run looks at its stop condition
before the flag goes down. Without requests an idle wait reads that flag
and nothing more.

| VMM | Disk | Setting that matters |
|---|---|---|
| QEMU `virt`, `microvm` | `virtio-blk-device` | `cache=writeback`, modern mmio |
| QEMU `q35`, `virt` with PCI | `virtio-blk-pci` | `disable-legacy=on` |
| Firecracker | `drives` entry | `cache_type: Writeback`; the default offers no flush |
| Cloud Hypervisor | `--disk` | none |

## D4. Commits, and what a cell may rely on

Changes gather in memory as the volume's **next commit**. A commit
starts at an `fsync`, when its data reaches half the cache, 5 s after its
first change, before a cell is saved, and, if anything changed, when the
volume is detached and at `rhizo down`. One commit of a volume is written at a time; the `fsync`s
that arrive meanwhile share the next one.

1. The commit's blocks and changes are set apart. Later writes make the
   commit after it; one to a block being written copies it first.
2. Data goes to **free** blocks, never over data a commit holds, and the
   record goes to the log, at the same time.
3. When all of it is written, one flush. The commit is then durable:
   waiting calls return and the blocks it replaced become free.

At most 8 of a volume's requests are in flight, and while a commit is
under way at most 4 of them are reads, so readers never hold up a commit.

One flush is enough because of the CRCs. At attach, the last commit of
the log counts only if its record and all its data match; a commit cut by
a power loss was never acknowledged. Its data is at most half the cache,
so the check is short.

**A commit that does not check** ends the log. Every block of a record
names its generation and commit number, so what was dropped can be told
apart:

- **The last one**: the volume attaches at the commit before it, and the
  kernel reports "last commit dropped" with its number on the console, in
  an audit record and in the volume's line of `rhizo volume ls`, until the
  volume is detached. A power loss during a commit and later damage to an
  acknowledged one look the same, so the report claims neither. If none of
  its blocks can be read, nothing shows that the commit existed.
- **An earlier one**, with a later commit of the same generation behind
  it: commits are written one at a time, so this is damage, not a power
  loss. The volume is refused, not rolled back past acknowledged commits.

**What a cell may rely on:**

- After `fsync` or `fdatasync` returns 0 on any descriptor of a volume,
  every change made to that volume before the call survives a power loss.
  The same holds after each `write` on a descriptor opened with `O_SYNC`
  or `O_DSYNC`.
- After a power loss the volume is as it was at one commit: changes are
  kept in the order they were made, up to some point. A rename is whole
  or absent, and never lands before data written earlier.
- One `write` may be split between two commits.
- Without `fsync`, at most the last 5 s or so of changes are lost.

"Power loss" covers the end of the VM, of the VMM and of the host, as far
as the host's file system keeps its own promise for `fdatasync`.

**Errors.** The first request that fails or is lost, a read included,
**fails the volume**: `fsync` and every later call on it return `EIO`
until it is detached and attached again, or the VM starts again. The other
volumes go on, unless the device itself is lost or a flush failed while they
had writes on their way (change `fail-with-the-disk`). There is no retry: after
a failed flush nobody knows what is on the disk.

In the same VM the volume is attached again as at the last commit whose
flush succeeded, which the kernel keeps for each failed volume. The commit
that failed is dropped even if it reads as whole, and reported as a
dropped last commit is: the host may show blocks from its cache that it
will never write. The next commit takes the dropped one's place in the
log. If only the header after a change of log is in doubt, the volume is
as at the commit of either log; neither lacks an acknowledged one. The
kernel attaches once none of the volume's requests is in flight, so no
late write lands in the volume.

**The last commit is written again** before the first new one after any
attach. After a restart of the VM on a host that kept running, the kernel
no longer knows that a flush failed, and the host may show a commit it
will never write; a new commit on top of it would be lost with it. So the
kernel reads the last commit whole and checks it, then reads it again in
pieces, checks each and writes it where it is, with the same bytes; then
both headers; then a flush. A power loss meanwhile changes nothing.

- If it no longer reads as it was attached, the volume fails with that
  reason. The whole check comes before the first write.
- The first record of a log needs only the headers: it was flushed, with
  its data, before the header that names its log.
- A volume that is only read is never written. An `fsync` does all this
  even if nothing changed, as what it promises may be the commit in doubt.
- It holds one request's blocks and one block of the record at a time, and
  has one request in flight, so reads and other volumes go on.

It delays the first commit after an attach. Measured with the default
cache and the largest last commit it allows (512 blocks, 2 MiB), on a file
of a shared x86_64 host (release, `fdatasync` for a flush, no VM), 5 to 10
runs: 15 to 27 ms with its blocks in order (103 requests), 23 to 31 ms with
none next to another (1,549 requests); a commit after it took 0.1 to
0.3 ms. The reads came from the host's cache: a disk that takes 0.1 ms for
each request would need about 0.15 s in the second case.

**A limit.** A host that drops blocks and never reports an error can still
lose an acknowledged commit; nothing in the kernel can see that.

The console and the audit log say what failed: the device's status for a
request, a short read, no answer in 30 s, or a device that broke the
protocol. A lost device stays lost until the VM starts again.

**Space.** A volume's size counts, for each file, the blocks up to the
last one written, holes before it included: that is what its block map
takes in memory. A file made longer with `ftruncate` alone counts nothing
for it. `du` counts the blocks a file holds, so for a sparse file it shows
less than `df`; the user documents say so. The data area is larger than
the size by the cache's size, which bounds the blocks of the two commits
that can hold old and new versions at once. So overwriting a file never
fails for space, even in a full volume.

Alternative: overwrite in place with a journal of metadata. Rejected: a
power loss would leave a mix of old and new blocks, and the promise above
would shrink to "each file is some mix".

## D5. Memory: names and maps in memory, data in a fixed cache

A volume's tree stays a `Tables`. Files gain a second representation,
`Node::Stored`: a size and one `u32` per block, its place on disk. Every
name operation is today's code and does not wait for the disk, but for
two cases: the tree is being read for the other log (D2), or 64 KiB of
changed names wait for a commit under way to end.

A volume takes this memory while attached, fixed when it is created:

| Part | Bytes |
|---|---|
| Block maps (4 bytes a block, twice while one grows) and two bitmaps | 9 bytes a block + 2 bits a block |
| Names and records | files × 512 |
| Cache | 4 MiB unless given, at least 1 MiB |

About 10 MiB for a 1 GiB volume with 8,192 files (the default). It is
**set aside at attach, outside every cell's limit**, through the check a
reserved root's memory passes, and the grant is refused if it does not
fit. While an attach reads, what it has filled counts twice for other
cells, as taken and as set aside: they may take less, never more. Once
attached, what the volume holds comes out of what is set aside, in one
step, and nothing counts twice. It returns when the volume is detached.
Nobody pays per block, so a cell with a 16 MiB limit can hold gigabytes,
and no other domain's memory figures move as a volume fills.

**All volumes together** take at most a quarter of the memory cells share,
fixed at boot, and at most 32 can be attached, the entries of the table.
So neither one large volume nor many small ones can take the machine from
the cells. **A refused attach changes nothing**: the memory is checked and
set aside first, attaching only reads the disk, and the grant and the
mount are made last. On any refusal (no room, a volume that breaks its
format, the exposure check, the mount point) the memory goes back. A
refusal for memory gives what the volume needs and what is left.

The cache belongs to one volume. Clean blocks are evicted by a clock; a
block read for a waiting thread stays until used once. Dirty blocks take
at most the whole cache over two commits; a writer that finds it full
waits. A read that misses brings the rest of what was asked, or 64 KiB
when the file is read in order, as far as it is contiguous on disk.

The file limit of 4,096 (`INODES_MAX`) is replaced by the volume's own,
up to 32,768 (D2); free records are then found through a list, not a scan.

Alternatives:

- **Charge the cache to the cells that use the volume.** Rejected: with
  two cells the charge would move as either reads, and end with either.
- **One cache for all volumes.** Better hit rates, but one domain could
  push out another's blocks and see it as time.

As built, an attach goes in bounded parts:

- **A part ends after so many blocks of files** (`TOUCHED_MAX`), not only
  after a request's worth of log: a change to a large file is applied over
  several. The next request then reads the same place of the log again, so
  going on takes no more state than how far it was.
- **While the log is read, a map is in pieces**, each up to its last block
  written, so holes cost next to nothing. Each map is put in one piece at
  the end, within the memory set aside for maps while they grow.
- **Blocks held over from earlier commits are at most the volume's**, which
  is checked. Only the tree that begins a log names them, each once; no
  change is taken while it is read, and a volume never shrinks.
- **The last commit wrote at most the cache's blocks**, which is checked
  before they are read: all of them were in the cache as it began, and the
  cache's size never changes. So its check stays short.

## D6. Waiting for the disk

`Wait` gains two forms, both plain data:

- `Wait::Volume`: the call needs a block that is not in memory, or room in
  the cache. The thread is back at its instruction and makes the call
  again. How many bytes the call moved already is in the thread
  (`Thread::done`, change `complete-blocking-calls`), so a large `read` or
  `write` returns its full count, as on Linux, and an appending `write`
  repeats nothing.
- `Wait::Commit { result }`: the call is over and returns `result` once
  the volume's current changes are durable, `EIO` if the volume fails.

A signal ends the first with that count if it is not 0, and leaves the
second alone (`fsync` is not interrupted on Linux either).

As built (task 2.3):

- `Wait::Commit` also names the mount and the commit's number, so
  `Abi::disk_answered` ends it from the cell and its files alone. The
  kernel calls it when the disk answered and when a view is revoked, before
  anything else is mounted.
- A call in `Wait::Volume` that moved nothing yet is not ended by a signal:
  the handler runs and the call is made again, with `SA_RESTART` or
  without, never `EINTR`. Linux does not interrupt these calls either.
- A write with `O_SYNC` or `O_DSYNC` that must wait for room after moving
  bytes first waits for their commit, and is then made again. So the count
  a signal ends it with is of durable bytes. If that commit fails, the call
  returns `EIO`, not a count.
- If another thread closes the descriptor during a wait and its number goes
  to another file, D2 of `complete-blocking-calls` says what happens.
- Until task 3.3, `can_capture` says no to a cell with a volume or with a
  thread in such a call: suspend, save, fork, template and bundle leave it
  running.

`fsync` through a read-only grant waits for changes already made or a
commit under way, and never starts a write by itself. A detach and
`rhizo down` commit only if something changed. What that leaves: a
reader's `fsync` can return while the last commit found at the attach is
still in doubt (its flush may never have been acknowledged).

In a snapshot, `Wait::Commit` takes wait code 4, written only from the
version of task 3.3; `Wait::Volume` is stored as ready to run, with the
thread's `done` beside it. A kernel before that version never writes a
file that loses either wait in silence.

`rhizo-fs` stays without hardware and clock: the store lists the requests
it wants, takes their results, and is told the time. Host tests run it on
a disk in memory that can lose power at any request. A cell's call sends
its requests to the device at once; the boot CPU's poll takes the results
and wakes the cells through the path the network card uses.

The commit's encoding and CRCs run in 64 KiB pieces, never all under one
hold of the volume's lock.

## D7. Grants

A volume in use is a live view with the host as its owner:
`Object::View`, numbered at attach. Everything views already do applies:
the mount (`..` and `rename` stay inside), `READ` and `WRITE`, one grant
per cell and view, the exposure check on every flow from a writer to a
reader, `EIO` after revocation. What differs is in `views.rs`: a stored
view has no owner's grant, ends with its **last** grant (final commit,
then detach) and sets aside D5's memory.

- **Who may attach.** Only the host's operator creates, removes and
  grants volumes. A scoped client (`rhizo scope`) is refused. Removing an
  attached volume is refused.
- **Rights only shrink.** A grant has `read`, or `read` and `write`. No
  derived grant holds a right its source lacks, and a copy's never holds
  `write` (D8). A cell cannot pass its grant on.
- **Several cells** may hold one volume, several of them read-write:
  they see each other's changes at once, like processes on one machine.
- **Between domains.** The exposure check covers those who hold the
  volume together. A volume granted to one domain, revoked and granted to
  another carries data from the first to the second. That is the
  operator's act, as loading a saved cell elsewhere is; both grants are
  audited, and a holder is marked exposed (`Cell::exposed`).

As built (task 3.2b):

- The host starts a grant and is told how it ended: the first one attaches
  the volume, then the grant and the mount are made together, last. A grant
  refused detaches a volume attached for it.
- The volume's lock settles its memory after each call: what the volume
  holds now comes out of what is set aside for it. So the two never drift,
  whichever CPU reads.
- A blocked call's CPU sends the volume's requests at once. The boot CPU
  sends the rest, takes every answer and wakes the holders. A CPU that wants
  it to look stores a flag and then reads whether the boot CPU may be
  waiting; the boot CPU stores that mark and then reads the flag, all
  `SeqCst`, so no wake-up is lost.
- Threads waiting for a volume look again only after an answer of a volume
  their cell holds, or when it loses one. A thread whose own blocks are not
  there yet makes its call again from the bytes it moved, not from the
  start.
- The steps that take milliseconds (the tree's check at the end of an
  attach, the free at a detach) follow a grant by the host, once each: no
  cell can ask for another.
- An `fsync` beside a cell that never stops, on the same CPU, waits for its
  slices of about 20 ms: the boot CPU takes an answer only between slices, a
  commit is three requests, one after another, and the cell then waits its
  turn too.
- So the boot CPU, the only one that looks at the disk, runs half slices
  while the disk has requests (task 3.4c): a timer tick ends a slice that ran
  for half its length. A write, an `fsync`, a read and a short sleep then
  take 67 ms instead of 107 beside one busy cell, and 119 instead of 132
  beside two (x86_64, one CPU, emulated, medians of six). Looking at the disk
  at the tick instead, inside the slice, gave 85 and 128 ms and took more
  code: a slice has one tick before the one that ends it.
- A cell can keep the disk busy for ever, and the slices of that CPU short.
  Two busy cells beside it then pay 0.013 % of their time (150 million rounds
  each, 77 turns instead of 40, about 2,700 instructions a turn; what caches
  lose is not in this figure). It moves no CPU time between domains: weights
  and caps count time, not slices.
- When a volume fails, the console says so once. It detaches with its last
  grant, without its last commit. The host keeps what attaching it again
  needs.

## D8. Suspend, resume, copies and files

The volume's **contents never enter a snapshot**: they outlive it by
design. A snapshot holds how the cell reaches them.

**Record (format version 20).** For
each volume: label, rights, mount point, volume identity and the last commit when it was taken. For each
description open on it: which volume, the file's number and the commit
that made it (so a reused number is not taken for the same file), offset
and flags. For each thread: the waits of D6. A step from the version
before adds none of these.

| Operation | What happens to a volume |
|---|---|
| Suspend, resume in one VM | The grant stays, the volume stays attached, and files open or removed while open are kept. Invisible to the cell, except for what others wrote |
| Thread waiting in D6 | `Wait::Volume` makes its call again; `Wait::Commit` waits for a new commit, which holds its changes too |
| `rhizo fork`, copies of a template | A derived grant with **`read` only**, at the same path; writes fail with `EROFS`, also through descriptors open for writing |
| Freezing a template | The template keeps its grant and the volume stays attached; nothing writes through it |
| `fork(2)` in a family (`add-cell-processes`) | The family shares the mount read-write, as it shares its other files |
| `save` | First a commit, waited for, so that a file never knows more than the disk; then as today |
| `save --since` (diff) | Pages only; the volume's record is written whole |
| `save --with-views` | A volume is not copied into the file; its record stays |
| `load`, bundles included | No authority: each mount point is empty and open files fail with `EIO`, unless bound |
| `load --bind-volume LABEL=NAME` | Granted with at most the recorded rights and reopened. Refused if the identity differs or the volume is **older** than the record. If it is newer, it loads and the reply says so |

In a bundle a binding applies to every member that holds the label.

**As built (task 3.3).**

- The commit recorded is the one that holds every change made when the
  cell was suspended, durable or not: a file made since the last commit
  is named by that one, so a volume that never reached it is older than
  the record.
- A mount is named by the inode of its mount point, in the files section
  and in a thread's wait. An open file whose node is no longer the one
  recorded fails with `EIO`, alone.
- A thread's `done` takes the upper half of the word that holds its
  identifier, which version 19 refused unless it was zero: the step from
  19 changes the version alone. More than a call moves (`0x7ffff000`) is
  refused.
- While a cell is suspended the kernel holds the nodes it has open (a
  table beside the store's), until its resume, its end or the end of its
  grant. Without that, a file it removed goes, and another cell's file
  can take its number **in the same commit**, which the record does not
  tell apart. So `save` waits for the commit recorded while the cell is
  still suspended, before its bytes leave the kernel (task 4.2).
- Those nodes move out of the cell's files as it is suspended: nothing is
  allocated for them in the volume. What they take in the kernel counts
  against the memory of the suspended cell; past its limit, or without
  room for the table's entry, the suspend is refused and the cell runs on.
- A write or truncation through a live view needs the view's right to
  write, whatever the descriptor's flags say: a snapshot's flags come
  from bytes anyone may have written.
- `save --with-views` keeps a volume's record and what is open on it.

**As built (task 3.3b).**

- A copy's grant on a volume has `read` only, and so has its mount: the
  right is looked at where each call reaches the volume, so descriptors that
  were open for writing get `EROFS` too. A copy of a copy is the same.
- A copy takes over a call its source was making. It repeats the call from
  the bytes already moved: a read goes on; a write returns those bytes, or
  `EROFS` if there were none.
  A thread waiting for a commit waits for it in the copy as well.
- A template keeps the source's grant, so the volume stays attached while no
  copy runs. Revoking that grant takes the volume from the template and from
  every copy.
- A copy restored from a template's snapshot finds each view by the key of
  the template's grant, not by its label: the grants of owners have none.
- A child a cell makes gets no volume, nor any other view: its calls in
  progress on one end with `EIO`.
- To let one copy write, the host revokes its grant and grants the volume
  again: a cell holds one grant on a volume.

**As built (task 3.3c).**

- The host attaches the volumes first, then loads. A refused volume refuses
  the load: nothing of the cell is left, its file can be loaded again, and
  the volumes no cell holds are detached. Refused: another identity, a last
  durable commit before the one recorded, a label no cell recorded, a volume
  not attached, and a grant the exposure check denies.
- A volume is newer if it holds a change made after the commit recorded,
  durable or not; its name is given with the loaded cell.
- The cell writes only if the record's rights and the host both say so. The
  files section also says whether the mount was writable, and for what each
  descriptor was open; neither gives a right.
- Nobody owns a volume on disk. A file that says its cell does is refused
  where the volume would be mounted: a revoked owner keeps its files.
- A file removed while open has no name in the volume: once the volume was
  detached, its descriptor fails with `EIO`, alone.
- A bundle is loaded whole or not at all. A volume goes to every member that
  recorded its label.
- A template loaded from bytes takes no volume.

**Why copies only read.** Two copies of one agent believe they are the
same process: same buffers, same open database, same position. Both
writing one volume would corrupt what a single process would not, without
either doing anything wrong. Reading is what most copies need (a dataset,
a cache of packages). The host can grant one of them `write`, or a volume
of its own.

Alternatives:

- **Copies share it read-write**, as live views do today. Rejected for
  the reason above; live views in memory keep their rule.
- **Copies get nothing.** Safe, but a template could then not carry a
  dataset, which is the best use of both.
- **Each copy gets a copy-on-write clone.** The right meaning of `fork`,
  and the format allows it later (data is never overwritten in place). It
  needs reference counts and blocks shared between regions, so it is a
  change of its own.
- **Refuse to load a cell whose volume moved on.** Rejected as a default:
  another cell adding a file would make every saved cell unloadable.

## D9. The host

- `rhizo up --store FILE [--store-size SIZE]` makes the file if missing.
- `rhizo volume create NAME --size SIZE [--files N] [--cache SIZE]`,
  `rhizo volume ls`, `rhizo volume rm NAME`.
- `rhizo run --volume NAME:PATH[:rw]`: granted before the first
  instruction, read-only unless `rw`; the label is the volume's name.
- `rhizo grant volume NAME --to CELL --at PATH --rights read[,write]
  [--label L]` for a running cell; `rhizo revoke` as for any grant.
- `rhizo load --bind-volume LABEL=NAME[:rw]`: read-only unless `rw`, as for
  `run`; with it the cell writes if the file says that it could.
- Unless told otherwise: a store of 16 GiB, sparse; a volume with 4,096
  files and 8 MiB of cache.
- The server of `up` locks the store (`flock`) before it starts the VMM,
  which inherits the lock: if the server is killed, no other VM gets the
  store until the VMM ended too. A path with a comma is refused: the VMMs
  take it among their options.

Protocol version 16: requests `volumes`, `volume-create` and
`volume-remove`, a `Grantable` for volumes with a path, and lists of
volumes in `run` and `load`, written only when not empty, so either keeps
its bytes without them: in `load` at the end, in `run` after the byte of
`watch`, which says that they follow (its end tells what is there by what
is left). A label bound twice, or a volume given twice to a cell, is
refused as the frame is read. A reply can name the volumes that changed
after a save (D8). Encoded for the version before, each is refused, and
none is read there. An attach that reads a large log answers
when done, cells running meanwhile, as a `load` does.

**As built (task 4.2).**

- A request that needs the disk waits aside, while cells run and other
  requests are answered; those that wait take their turns, one step of the
  store at a time, at most 32 of them. A new connection of the host drops
  them with what they had done.
- One that needs nothing more of the store does not wait for those before
  it, nor does any wait behind a transfer that waits for another to end: a
  slow host of one scope holds only transfers. `volumes` waits for one read
  or write of the store's table at most.
- **A disk that never answers** is given up 30 s after it was asked: every
  request that waits is then refused, `volumes` with them, and the power
  off goes on. A disk that is slow and answers has no such limit: requests
  on volumes wait for its steps before theirs, and the power off for all
  that is left to write.
- `run`, a grant and a load first attach every volume they name, and are
  then executed whole. Whatever comes of them, a volume no cell holds is
  detached, but one that the load in progress is to give a cell.
- A loaded cell takes its volumes as it is resumed, as it takes its other
  bindings: its `resume` waits for the attach, and names the volumes that
  changed. A bundle runs from its load, whose reply names them. If the cell
  does not get its place in the tree, it is suspended without them.
- An `fsync` after an attach commits once more though nothing changed (D4),
  so a volume may be named as changed for that alone.
- A save waits for the commit that holds what the volumes of its cells hold
  as it is asked. The record of a template is made as it is saved: it never
  names a commit later than the last durable one, as what the template has
  open is older. A volume whose disk failed refuses the save, until its
  grant is revoked. A grant revoked while the cell was suspended is not
  waited for: a file that then names a commit the disk lost is refused as it
  is bound.
- `shutdown` stops the cells, then waits for every volume: for a disk that
  never answers, 30 s in all, as it is given up once for every volume.
- A scoped client gets none of it, nor may it resume a loaded cell that is
  to get volumes. It may save, which waits as above, and list the grants
  of its own cells: a volume's number, rights and label, not its name.

## D10. Cost

- **Without a volume**: `Node::Stored` exists only in volumes, which are
  reached through the test on `views` that every file call makes today.
  The store hangs off the same box, so `Tables` does not grow. No system
  call, switch or fork gains an instruction; the gated counts show it.
- **With one**: a cached read is today's read through a view plus a
  lookup in the cache.

| Metric | What |
|---|---|
| `volume.hit_insns` | A cached 4 KiB `pread`, instructions |
| `volume.read_us` | A 4 KiB `pread` from disk |
| `volume.fsync_us` | A 4 KiB `write` and `fsync` |
| `volume.read_mib_s`, `volume.write_mib_s` | 64 MiB in order, `fsync` at the end |
| `volume.attach_ms` | Attach of a volume with 8,192 files and 1 GiB |
| `volume.load_us` | A cell loaded from bytes with its volume bound, attached already |
| `volume.poll_insns` | A poll of the disk beside a commit, 31 volumes attached |
| `volume.fsync_busy_us` | A write, an `fsync`, a read and a short sleep beside a cell that never stops, on one CPU |
| `volume.revoke_copies_insns` | A revoke that ends the mounts of 500 suspended copies |
| `volume.suspend_copies_insns` | A suspend beside 1,000 suspended copies that share the volume |
| `volume.remove_open_insns` | A removal on a volume with 1,000 files open |

### The dataset of 1 GiB (task 5.4)

A workload of its own, `bench=dataset`, in a VM of 512 MiB, where volumes
may take 128 MiB. The figures above stay in their VM, and no counted figure
moves.

1. A cell writes 1 GiB into a volume of the default files and cache (8 MiB),
   each block with words that say where it is, calls `fsync` and ends.
2. A cell with the volume read-only opens the file, reads its first block,
   closes it and sleeps: the template. A second template is the same program
   without a volume.
3. 100 copies of each kind: those without the volume first, so that what
   they take is known, then those with it, all alive. Copy `i` reads
   the `i`th hundredth of the file, checks every word and sleeps, so that
   together they read all of it once. Those without a volume read as many
   bytes from `/dev/zero`, with the same loop and buffer: what is left
   between the two is the descriptor, its view and what the kernel keeps.

| Metric | What |
|---|---|
| `volume.dataset_copy_bytes` | Memory a copy takes more than one without the volume: what is taken with its 100 asleep after reading, less that of the other 100, by 100. In frames, the pages of the kernel heap included |
| `volume.dataset_copy_us` | The time of a copy with the volume, median of 100 |
| `volume.dataset_plain_copy_us` | The same without it, in the same boot |
| `volume.dataset_read_mib_s` | The 100 copies' reading, all together |
| `volume.write_cached_mib_s` | 256 MiB written in order with an `fsync` at the end, 96 MiB of cache |
| `volume.write_small_cache_mib_s` | The same with 8 MiB of cache |

- **What must hold** is checked in the run, not only reported: what is set
  aside for volumes is the same before the first copy and after the last
  read, and `volume.dataset_copy_bytes` stays under 64 KiB. That is there
  to catch a copy that keeps the 10 MiB it read; a small rise is for the
  metric's key in the baseline to show.
- **Whole heap pages, not live bytes**: the heap counts its allocations, not
  their bytes, and counting those would add to every allocation whose
  instructions are gated. The error is the pages used in part, over 100 copies.
- **One hundredth each, not all**: 100 readings of 1 GiB measure the disk
  100 times over and say nothing more of memory, as the cache holds 8 MiB
  of 1 GiB either way.
- **The host** needs 2 GiB free for the disk, whose blocks are written this
  time: without them the workload is skipped, with the reason.
- **Where**: with the timed benchmarks and in the step of pull requests that
  gates no time (`--cells-only`), so that what must hold is checked there too,
  in one VMM: the memory does not depend on it, and a run writes 1.5 GiB. The
  memory figure does not depend on the machine either and can have a key in
  the baseline; the times get theirs with the others (task 5.2). How long
  the workload takes with KVM is not known; if it is over 60 s a boot, it
  runs weekly.

## D11. Hostile inputs

**A hostile store** (any file given to `--store`). A CRC proves nothing:
whoever forges a record computes it. Every value is checked before use,
and a volume is refused whole, never repaired:

- table: regions inside the disk, apart from each other, sizes and counts
  within bounds, names valid and distinct;
- log: records inside the log, commits in order, lengths within the
  record; at most the volume's files and blocks, so decoding never takes
  more memory than was set aside;
- tree: names valid (no `/`, no NUL, not `.` or `..`), each file and
  directory named once from a directory that exists, no cycle, sizes
  within the volume;
- blocks: inside the data area, each held by one file.

The kernel reads nothing outside the region through such a volume, and
its files are never public (`Page::is_public`). A fuzzer covers table,
log and tree, as for snapshots.

**A hostile cell** reaches a volume only through file calls.

- Its memory cost is fixed (D5) and its files and blocks are bounded.
- `fsync` in a loop: each waits for a commit, and calls that arrive
  together share one. One volume holds at most 8 of the 16 requests, and
  volumes take turns, so another volume always gets the device: requests
  the disk has no room for wait, one of each volume in turn, and no other
  goes before them, whatever cells call meanwhile. So a volume waits behind
  one request of each other, not behind all it has. Whether its cell still
  lives makes no difference: the boot CPU's poll sends what waits. If
  the disk is lost, each of them fails instead. Room for all that a volume
  can have waiting (8 requests) is made as it is attached, so waiting never
  needs memory.
- A disk that never answers costs the others half slices for at most 30 s,
  once: the kernel then gives the device up for good, every volume fails,
  and slices are whole again (`volume_attach_ends_with_the_disk`: a cell
  without a volume runs to its end while the disk is silent).
- What a cell sees of its volume (blocks and files until refused, its list
  of names with their numbers, zeros where it wrote nothing) is the same
  beside a cell of another domain that fills and empties its own
  (`volume_colluders`). Time is not: both use one disk.
- A removed file's blocks, or a removed volume's, are never readable
  again: a block never written reads as zeros without touching the disk.
  The bytes stay in the host's file until overwritten.

As built (task 3.4a), what a volume's requests cost others:

- **Whoever asks a volume for its requests pays for them**, in one call with
  interrupts masked. The longest is the one that begins a commit: it takes
  every changed block. A blocked call used to ask every attached volume, so
  a cell could pay for another domain's commit. Now it asks only the volumes
  its cell mounts, and the boot CPU's poll asks the rest.
- **A commit begins once 8,192 blocks changed** (32 MiB), or half the cache
  if that is less. While one is written, writers wait once as many blocks
  again changed, so the next is bounded too. Each commit is one whole state
  of the volume, never a
  larger one cut in two, so what a crash can show does not change. A large
  `write` changes one block after another and spans several commits, as it
  did before past half a cache; `truncate` changes one block at most, and
  the rest of its work is one record. `fsync` still ends only once the commit
  with all it covers is durable.
- **No `fsync` waits longer for this**: its own call sends its volume's
  requests as before, and those after an answer always left with the boot
  CPU's poll. A volume whose cells sleep or ended is committed by that poll.

Longest `Volume::next`, on the host (release build, thread CPU time, four
runs on a machine at load 20 to 27):

| | Cache 4 MiB | 64 MiB | 1 GiB |
|---|---|---|---|
| Begins a commit of half the cache | 0.04 to 0.07 ms | 0.7 to 1.2 ms | 10.8 to 15.7 ms |
| Any other | up to 0.05 ms | up to 0.3 ms | up to 0.15 ms |

The bound makes the last column's first figure that of the second. In the
kernel (x86_64, `-icount`, cache of 512 MiB filled to its limit), the longest
masked send went from 9.2 to 2.5 million instructions, and writing 254 MiB
and committing it all from 782 to 804 ms of virtual time (3 %). That counts
instructions: the time a real disk takes for its flush, one more every
32 MiB, is not in it (`volume.write_mib_s`, task 5.1, will show it).

As built (task 3.4b), what the boot CPU does for volumes while it runs
another domain's cell. While a commit is under way, or a call changed a
volume, it polls between that cell's slices and calls, at most once per
20 us; a call elsewhere interrupts it only while it is idle.

- **A poll asks only the volumes with something to do.** The lock of a volume
  notes after each call whether it wants the disk, and the poll reads that
  note. It used to lock every attached volume, twice. Volumes that commit at
  once are still asked each, about 570 instructions, and a store has 32 at
  most.
- **What suspended cells have open is kept in the order of the cells**, so a
  grant that goes with all its copies finds each at once. It was searched
  from the start for each, in one turn with interrupts masked.

Instructions, x86_64 under `-icount`, before and after:

| | Before | After |
|---|---|---|
| A poll, 1 volume, which commits | 1,315 | 1,350 |
| A poll, 31 volumes, one of which commits | 18,126 | 2,761 |
| A revoke that ends 250 suspended copies' mounts | 0.69 M | 0.53 M |
| 1,000 copies | 5.0 M | 2.1 M |
| 4,000 copies | 56.0 M | 8.6 M |

What is left grows with the copies, not their square: some 2,100
instructions each in the revoke. Suspending or resuming a cell also costs
more the more copies share its volume (0.15 to 0.63 M and 0.02 to 0.17 M
from 250 to 4,000), paid by that request; cells without volumes do not see
it when suspended.

**Between domains.** With separate regions, caches and memory, nothing a
domain can read depends on another's use of its volumes, except time: the
disk is shared. It joins the timing channels listed in
`docs/security.md`.

**A hostile or stalled device**: any used-ring entry, length or status
gives an error or lost data, never a wild access, a panic or a wait.

## Risks

- **Names in memory** limit a volume to files in the hundreds of
  thousands. The B-tree of D2 is the way out if a workload needs more.
- **A flush per half cache** limits writing in order on slow disks, as
  `volume.write_mib_s` shows. A larger `--cache` may raise it or not: with
  KVM, 96 MiB against 8 MiB wrote 1.4 to 1.5 times as fast on one class of
  machine, the same on another and 0.65 times on a third
  (`volume.write_cached_mib_s`, `volume.write_small_cache_mib_s`; one or
  two runs each).
- **Damage by the host's disk** to the last commit drops it, with a report
  that cannot tell it from a power loss (D4). Damage to older file data is
  not detected at all: keeping data at rest whole is the host's job.
- **Polling**: with other cells running, a finished read is seen when the
  boot CPU next polls. If `volume.read_us` shows it under load, the
  waiting CPU polls too.

## Next after this change

Mapping and starting files of a volume (`mmap`, `execve`), and advisory
locks (`flock`, `fcntl`), are the next change after this one. The obvious
first uses of a volume need them: Python packages with compiled modules
are mapped, and SQLite locks its database. Until then a mapping fails with
`ENODEV` and **a lock is refused with an error, never granted falsely**: a
program told that it holds a lock would corrupt what it shares.

## Decided by the coordinator

1. Copies (forks, templates) keep volumes read-only (D8).
2. Loading a cell whose volume is newer than the save is allowed and
   reported; an older volume is refused (D8).
3. `rhizo run --volume` is read-only unless `:rw` is written (D9).
4. `mmap` and `execve` of files in a volume, and file locks, go to the
   next change (above).
5. A volume's memory is set aside outside every cell's limit: about 9 MiB
   for 1 GiB and 18 MiB for 10 GiB with the default files and cache (D5).
   Writing the code of 2.1 and 2.2 corrected these to about 10 MiB and
   31 MiB: a map takes its size twice while it grows.
