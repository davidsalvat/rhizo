# Design

## Context

`Fs` is an `Arc<Tables>`. A fork clones the `Arc`. The first change copies
the tables (`Arc::make_mut` in `deref_mut`), and the first change to an
inode or a pipe copies that one (`inode_mut`, `object_mut`). None of these
can fail.

Sizes, measured on the host with the size classes of the kernel's heap
(except the pipe and the interest list, which are the sizes of their data):

| Copy | Largest | Bounded by |
|---|---|---|
| Tables | 66 KB | 4,096 inodes, 1,024 descriptors |
| A directory's names | 1.3 MB | 4,096 inodes, names of 255 bytes |
| A file's block list | 512 KiB (266 KB for a file of 128 MiB) | 256 MiB of data |
| A pipe | 64 KiB | its capacity |
| An `epoll` list | 24 KB | 1,024 descriptors |

The kernel's reserve is 8 MiB, or an eighth of memory if that is less. One
fork call makes up to 1,024 copies, so even the tables alone, 66 MB, pass
it.

## D1. A change that needs a copy says so before it changes anything

Each operation that changes an inode or an object checks it first, once it
knows it will succeed otherwise. An inode only this cell holds
(`Arc::strong_count` of 1) passes. A shared one needs room for its copy. If
the operation was not given that much, it fails with the bytes needed for
all it would copy, and nothing has changed. `rhizo-abi` then asks the kernel,
gives the room and runs the operation again. A count of 1 is stable: only
this cell can raise it.

**The tables** are asked for before the call runs, in the calls that change
files or descriptors. One list in the dispatch of system calls names them
(`Abi::handle`); any other call pays nothing, and on tables of its own one of
the list pays for one test of a flag. Every spawned cell starts on the tables
of one common empty file system, so this matters to all cells, not to forks
alone. Two kinds of call are not on it and ask later: `epoll_wait`, once it
has an event to mark as seen, and reads and writes, once they know that the
descriptor is a file, a pipe or an event counter and not a socket. A call that
copies tables unasked stops debug builds, which the in-kernel tests are.

**Asked and held.** Several CPUs could each be told yes for the same memory.
So what is granted is set aside in `RESERVE` in the same hold of the
allocator's lock that checks it, and released once the operation is over. In
between, each frame the kernel heap takes on that CPU leaves what is held, so
it is not counted twice. The kernel's reserve is never spent.

**Waiting for a report.** An ask that is refused while free blocks are out
with the balloon device waits for them, as every check of room for cells does
(`memory::after_report`): 1 s at most, only after a refusal. The frames lock
is not held; the cell's own lock may be, and the CPU that reports takes no
cell's lock before it gives the blocks back.

**What others see.** While a copy is being made, a page fault or a call of
another cell can be refused for memory that is promised and not taken yet. A
fault without memory ends its cell, as on any full machine. The promise is
for memory the copy takes within the same call. What it asked too much, by
frames the heap had free, comes back when the call ends. The alternative is to
let the fault have the frame, and the copy would then take the kernel's
reserve.

**It ends.** An operation on the cell's own files runs at most twice. The
first run names everything it would copy, the cell is locked in between, and
what it shares cannot grow: another holder's change makes a new inode and
leaves this one. A live view's files can change between the runs. An
operation there runs at most four times and then fails with `ENOMEM`, having
changed nothing.

**The error** (decided by the coordinator): `ENOMEM`, which Linux gives for
`open`, `mkdir`, `unlink` and `rename` when the kernel has no memory. `write`
and `ftruncate` give `ENOSPC`, as today when there is no memory for a block.
What creating a name answers today when there is no room for it stays
`ENOSPC`.

**`close` can fail with `ENOMEM`** and then leaves the descriptor open. This
differs from Linux, where a descriptor is gone after `close` whatever it
returns. A program that ignores the error keeps the file or the pipe's end
open, so the reader of a pipe may not see its end. It happens only at a
fork's first change to its descriptors, or to a pipe it shares, with no
memory left. All closes that are not `close`:

| Close | Without memory |
|---|---|
| `dup2`, `dup3` over an open descriptor | `ENOMEM`, both descriptors as they were |
| End of the cell, by `exit`, a signal or the host | drops its references; copies nothing, never refused |
| `close_range` | not in this kernel (`ENOSYS`); if added, `ENOMEM` before the first close |
| `O_CLOEXEC` at `execve` | no `execve` yet (`add-cell-processes`); it is to ask before its point of no return |

## D2. Who pays

A cell's names count against its memory (`charged`), but what a fork
inherits is not counted for it today.

- `Fs` keeps, beside the `Arc`, the bytes of names it inherited and has not
  counted (`owed`). A clone starts with all of its source's names; a fork's
  cost does not change with their number.
- When a cell changes a directory while `owed` is not 0, it first counts the
  names in that directory, at most `owed`, and `owed` falls by as much. This
  holds also when nothing is copied: if the source changed the directory
  first, the source made the copy and the fork is the only holder of the old
  one. Without this a cell could leave names counted for nobody with every
  fork.
- `counted + owed` is always the names the cell holds. So a cell never counts
  more than it holds, however often it forks. Nothing records which
  directories were counted, so changes to one can count names of others
  early.
- The source has counted its names already. What it copies while a fork
  holds the old one is lent (below).
- The tables a cell makes its own are counted for it: their whole size for a
  copy, and for a source only what they grew since it last counted them, as
  the old ones stay with its copies.
- A restored cell's tables are counted at its restore, in place or from
  bytes, as if it had just made them its own; one that got the shared base
  back is charged when it first changes them, as any other. Its suspend
  leaves them out of the count its resume takes over
  (`count-restored-cells`), so they count once.
- What a cell with a memory limit counts is set aside for it already, so it is
  not asked of the kernel. A limited cell, however full the machine, can
  change what it inherited as long as its limit has room: 66 KB of tables at
  most, and the names of the directory. Its limit then has that much less. It
  is not refused memory it was promised later, because the same frames are no
  longer promised.
- **Lent.** When a cell with a memory limit copies its tables, a directory,
  a file's block list, a pipe or an `epoll` list, there are two of them until
  the other holders let go of the old one, and only one counts with the
  cell's files. So what the copy takes, less the names it counts, also counts
  for the cell that made it, as far as its limit leaves room; only what does
  not fit is asked of the kernel and counts for nobody, as before. `Fs`
  keeps a weak reference to each old one with its bytes. They are credited
  once nobody holds it: when the cell asks for more than its limit leaves
  (for files, `mmap` or `brk`), or the list has grown since it was last
  looked through (below). Nothing is lent twice, a fork starts with none, and a
  resumed cell too, as all it has is its own. An operation that then fails
  or copies nothing gives its bytes back at once.
- **What a weak reference moves.** The other holder of a lent record, once
  the only one, changes it in place no more: `Arc::make_mut` moves it to a
  new allocation, as the lender still points to the old one. So it asks for
  that too: 128 bytes for a record, the size of the struct for the tables. A
  limit's room pays for it without counting it, as the lender counts the old
  place. Unasked it came out of the kernel's reserve, 512 KB for the 4,096
  records a copy can hold. A new record for a file emptied by `O_TRUNC` is
  asked for in the same way.
- **The list is as long as the limit pays for.** An entry takes 32 bytes and
  counts 64, so the list is counted with the room it has to spare. What is
  left of a limit that does not pay for an entry adds none. The list is the
  cell's own: no other cell fills it.
- **It grows in parts of 256.** All but the last are full. The first grows
  as any list, and holds two pages at most beyond what is counted as it does;
  each other is allocated whole, 8 KB, which the parts before it have counted
  already. No step copies the list or asks for all of it, and
  a part that empties goes back.
- **A look takes 64 parts at most**, 16,384 entries, under a millisecond: the
  first ones, which then go to the end, the entries still held filling up the
  last part. So each look goes on where the last stopped, and after as many
  looks as the list has 16,384s every entry was looked at. A cell at its
  limit looks at each call that wants memory; another once its list grew by
  half of what a look takes, or by half if it is shorter.
- **Known limit.** A cell at its limit with more than 16,384 entries can be
  refused although an old one was let go of, until its next calls reach it.
  One living copy holds at most 4,096 files and directories, its tables and
  what it has open, so it takes about four generations of copies that all
  live, with a cell that changed everything it has after each fork.
- Rejected: one entry for all past the first 16,384. To know when its last
  holder lets go, each record would need a mark, which every change in place
  has to clear, and nothing comes back before all of them.
- This holds for the copy as for the source: a directory costs 1 KB however
  few names it has, and what its names do not pay for is lent.
- A cell without a memory limit lends nothing: the kernel is asked, as
  before.
- A file that is the cell's own needs a longer block list as it grows. In a
  cell with a memory limit that comes out of the room its limit leaves, held
  during the call and not counted after it. Only what does not fit is asked
  of the kernel. The copy of a list that others share is lent, so a copy
  after each fork takes memory only until the limit is full.
- The slot of each block counts as a hole's does, 16 bytes with the room a
  grown list has to spare: 1/256 of the file data, 1 MiB for the 256 MiB a
  cell's files may hold. Uncounted, all cells together passed the kernel's
  reserve of 8 MiB on a machine with more than 2 GiB of file data. A limit,
  of a cell or of a volume, holds that much less data. What a file or its
  copies gave back while others hold it keeps counting without its slot.

Rejected: counting for good what a cell copied while others held it, as
`kept` does for a cell without a limit. A cell that forks and rewrites its
files again and again would find its limit smaller each time, until it is
suspended (measured: five rounds with a five-block file, 100 KB).

**Known gaps.**

- **File data** (D7 of `count-inherited-memory`, accepted by the coordinator
  until then). A weak reference would keep the block's memory, so blocks are
  not lent. A block a cell with a limit writes while others hold the old one
  is neither counted for it nor asked for. With D7 a fork of a counted cell
  counts what its source counts, the copy is taken from the pot, and `owed`
  starts at 0. It stays for copies of a host's template and of a cell without
  a limit, whose names are counted for nobody.
- **A cell at its limit** asks the kernel for what it copies, and can be
  refused because others took that memory.
- **A volume** whose owner lost it is no cell's to count: its tables and
  directories are asked of the kernel, but for 1 KB a change, which the
  limit's room pays for uncounted.

A fork that changes no directory counts none of its inherited names, even if
its source has removed them.

## D3. The host's operations and live views

- An operation of the host on a cell's files (a file put in, an entry of
  `/run/rhizo`, input, a module's mount) asks in the same way and is refused
  as it is refused today when it fails. It counts for the cell what the
  cell's own call would.
- **A file the host writes** says before what it adds
  (`Tables::write_file_cost`): the names it makes and its blocks with
  their slots, less those of a file it writes over. That is asked for and counted together with what
  the write copies, and set right by what the files hold after it. A block
  others hold gives no memory back, so it is asked for although a cell with a
  limit counts no more. Through a view, where the volume counts, the ask may
  be more than the write takes, and only near a limit does that refuse one.
- Under the host's lock only the allocator is asked. If it says no, the lock
  is let go, what the kernel keeps for speed is dropped and a report of free
  blocks waited for, and the change is made again, four times at most.
- **New limits** need no memory. Those set on files that share their tables
  are kept beside them, and the tables take them once they are the cell's
  own. Reads and copies see them at once.
- **An entry that cannot be taken away.** Taking an entry of `/run/rhizo`
  can be refused too, but leaves no name without its handle: each take
  undoes a put just made, whose directory is the cell's own by then, or
  comes before the rest of a request, which then fails whole (`ENOMEM`), or
  is made in a fork, whose memory is set aside already. A handle revoked
  leaves its name, as before this change.
- **Forks that copy tables at once.** Each copy of a cell with sockets names
  its own in its tables, and so does one with handles in its `/run/rhizo`,
  before it runs. The memory for all copies of the call is set aside once,
  before the first is made. Without it the whole fork fails, as it does
  without memory for page tables. The ask is at most the copies of the call
  times their records, 66 KB of tables and the names of `/run/rhizo`: about
  70 MB for 1,024 copies. A fork of a cell without sockets or handles asks
  nothing, whatever other cells hold.
- **Copies without the source's views** (a child a cell asks for, and a copy
  whose grants the grant table refuses) share its files as other copies do
  (`Fs::leave_views`): a view the source owns becomes the copy's own, as for
  an owner that loses it (below), and one it receives is unmounted. No
  content is copied, so only the tables are asked for. All copies of a fork
  get their tables before any of them takes a view's tree: files open there
  are opened again for each copy, which would copy a tree already shared. As
  in any live view, files in a view so kept cannot be mapped.
- **Names not counted yet** (`owed`) are kept over a suspend and resume in
  place by `Fs::uncounted` and `Fs::set_uncounted`: a snapshot does not hold
  them.
- **The tree of a live view.** An owner that loses its view keeps the files
  in a tree of its own, which shares the tables, directories and files of the
  old one, and so does each copy of it. Reading such a tree copies nothing
  (`Volume::read`), what it counts for the cell included, which every call
  looks at. A change says what it needs, the lock is let go, the kernel is
  asked, and the operation runs again (`Volume::change`): first for the
  tables, then for the directory or the block list, so a call may ask twice.
  The copy itself is made under the volume's lock: at most 66 KB of tables,
  and the directory.
- **Closing what is open on a shared tree** needs no memory: the descriptor is
  noted and closed when the tables are copied. So a cell that ends, or an
  owner that lost its view, copies no tables to close its files.
- What a tree copies is asked of the kernel and not counted for the cell, as
  a directory's copy by a source is (the known gap of D2), also for a cell
  with a memory limit.
- **Not asked for:** cells whose own files no copy ever shared change a view
  in memory without asking. If its tree is shared because an owner lost it,
  the first change copies it: once for each view so lost.
- **A view taken from a cell** (its grant revoked, or the view's owner ended)
  changes the cell's own tables, which a copy may share. The memory for them,
  and no estimate above it, is asked for as for a cell's own: executables and
  file pages kept for later go first. Without it the revocation still
  succeeds and nothing of the view is left: the cell ends. A template is
  dropped, and a cell asked of it later is refused as of one that is not
  there. The audit log says of each that it ended for lack of memory; to
  others it reads as killed, as `State` in the control protocol has no word
  for it. An end can take views from more cells: they end one after the
  other, not nested.
- **What that lets a cell do.** A cell that fills memory can end others as
  they lose a view: only cells and templates that share their tables with a
  copy, at that moment, with less than 66 KB left once what is kept is
  dropped. Memory limits, which are set aside, bound what it can fill.

## D4. Cheaper copies

Instructions of `rhizo-fs` in a release build on x86_64, counted by
callgrind over 1,000 rounds, 100 files in the directory:

| | today | checks | and D4's two | and shared names |
|---|---|---|---|---|
| open and close | 1,877 | 1,881 | 1,857 | 1,867 |
| create, close, remove | 7,606 | 7,666 | 6,924 | 6,995 |
| put a file, remove | 9,697 | 9,757 | 9,018 | 9,080 |
| rename there and back | 10,515 | 10,599 | 10,494 | 10,709 |
| fork, then remove a file | 41,818 | 44,435 | 43,939 | 21,778 |

The checks here are a prototype of D1 for inodes. The tables' check and the
counting of D2 are not in these figures.

With the final code of the first part (all checks, the counting of D2
and D4's two), against main just before it:

| | before | after |
|---|---|---|
| open and close | 1,877 | 1,838 |
| create, close, remove | 7,606 | 6,867 |
| put a file, remove | 9,697 | 9,127 |
| rename there and back | 10,515 | 10,550 |
| fork, then remove a file | 41,818 | 45,851 |

- `open` with `O_CREAT` finds the parent directory twice. Once is enough.
- Removing the last name of a file nobody has open copies its record (up to
  512 KiB of block list) to lower its link count, and then frees it. It is
  dropped instead.
- Names as `Arc<[u8]>`, shared by a directory's copies: 182 KB and 687
  allocations instead of 1,288 KB and 4,782 for the largest directory, and
  about half the instructions. Each name takes 16 bytes more. A pair of
  renames costs 1.8 % more than today (accepted by the coordinator, within
  the gate).

As built, against the code just before it (the last line asks for the
memory, as a cell's call does):

| | before | after |
|---|---|---|
| open and close | 1,871 | 1,876 |
| create, close, remove | 6,923 | 6,990 |
| put a file, remove | 9,190 | 9,249 |
| rename there and back | 10,533 | 10,637 |
| fork, then remove a file | 45,785 | 23,616 |

The longest names now take 17 % more memory to hold: 16 bytes more put them
in the heap's next size. What a name counts (`NAME_COST`) covers it. The
kernel is asked for the entries alone, 64 bytes each: what they take in tree
nodes as empty as they get, so up to 2.5 times what a copy takes, and 263 KB
for the largest directory. What a cell counts for the names does not change.

## D5. Other memory a cell sizes in `rhizo-fs`

| Allocation | Size | State |
|---|---|---|
| New name and inode | 512 bytes asked | asked and counted |
| Growth of the inode, descriptor and object tables | 66 KB in all | bounded |
| Data blocks and holes | 256 MiB | asked and counted (`write_cost`) |
| Copy of a shared 4 KiB block | 4 KiB a write | asked, not counted (`count-inherited-memory` D7) |
| Last names given by `getdents64` | 1,024 names | counted |
| Parts of a path | 53 KB, for one call | bounded |
| Copy of a view's tables | as the table in Context | D3 |
| A cell's own copy of a view when it ends or is suspended (`keep_own`) | shares the blocks | D3 |
| Snapshot | its encoded length | asked before (`suspend`) |
| Reading a snapshot | its length | bounded (`decode_room`) |

## D6. Considered

- **Copying everything at the first change**, with one question. A fork
  that writes one file would copy every directory.
- **Asking at the fork** for all it may copy. 1,024 copies of an idle
  template would need memory they never use.
- **Counting all inherited names at the fork.** A copy with a small limit
  could not start.
- **Ending the cell**, as a page fault without memory does. A call can say
  no, a fault cannot.

## D7. Order

Decided by the coordinator: three pull requests, a cell's calls first, then
the host's operations and live views at once, then shared names. Until the
second, the host's operations and live views can still exhaust the kernel's
memory as today.
