# Design

## D1. Where a lock lives

In the `Tables` that hold the file: a cell's own, or the volume's, behind the
lock the volume has already. A `Tables` gets `locks: Option<Box<Locks>>`, `None`
until the first lock.

- A cell learns of a lock only by asking about a file of the same tables. So
  no cell learns of locks on files it does not share: there is no list of the
  kernel's to look in.
- A cell without locks pays one comparison when it closes a file.

A lock is `(inode, first byte, last byte, exclusive, holder)`. `flock` and
byte ranges do not see each other, as on Linux for local files.

| Call | Holder | Gone when |
|---|---|---|
| `flock` | the open description | its last descriptor closes, or `LOCK_UN` |
| `F_OFD_SETLK` | the open description | the same, or `F_UNLCK` |
| `F_SETLK` | the process: today the cell, in `add-cell-processes` the member of the crew | `F_UNLCK`, the process ends, or it closes **any** descriptor of that file |

The last line is POSIX's, and SQLite is written for it.

In a volume, a description is the one the volume holds for the cell's
(`ViewFd`); a copy of the cell gets one of its own. A `flock` lock is an entry
in the list there, not two bits: a look at every description would walk what
all the cells have open. The process is the cell, by its identifier, which
only the kernel sees. What the process holds goes with the cell's mount
(`Locker`), what a description holds with its `ViewFd`, so a cell that ends or
loses its view leaves nothing, whichever way it goes.

The list and the cells that wait are beside the volume's tables (`Locks`),
under the same lock. A view that ended leaves files that the cell and its
copies share until one changes them (`bound-file-copies`): a lock there only
reads them, so it copies nothing and needs no memory for that, and a copy of
the files has no locks to forget.

`Tables::share`, which moves a directory of a cell into a volume, refuses one
with a locked file in it (`Busy`): the host asks again. Alternative: move the
locks too. Rejected for now: the locks would have to be counted anew and could
be more than a volume takes, for a case nobody has met.

## D2. Waiting

A call that must wait returns as a read of an empty pipe does: the thread is
filed in `Wait::Io` at its system-call instruction and makes the call again.
Signals and `SA_RESTART` then work as for those calls.

- **In one cell**, a freed lock adds one to `Tables::changes`, which wakes the
  cell's threads that wait, as a pipe does.
- **Between cells**, the refused call leaves `(inode, cell)`
  in the volume, under the volume's lock. Whoever frees a lock on that inode
  takes those entries out and hands the cells, once the volume's lock is let
  go, to the kernel (`Lock::freed`, a new method of the trait). The kernel
  puts them in a list and sets `WOKEN`, the flag the scheduler looks at
  already before it files a cell to wait. So:
  - no wake-up is lost: the entry is there before the volume's lock is let
    go, and a cell not filed yet is nudged;
  - the path of a system call and of a switch gets no new look;
  - a cell killed while it holds a lock wakes the others too.

  `Lock::freed` runs with the cell's files held, so it takes only the list's
  own lock, never the host's nor the sockets'.

**A cell that takes and frees a lock without pause** wakes all that wait for
that inode each time. It costs each of them one look, in its own CPU time:
the call made again and one pass through the volume's locks (D3). The cell
that frees pays for the list of those it wakes. An entry stands for a cell,
however many of its threads wait. If they wait for two inodes, or one that a
signal ended did for another, a lock freed on any inode wakes the cell, which
costs it a look at worst.

**Deadlocks.** Linux answers `EDEADLK` to an `F_SETLKW` that would close a
circle of processes. Within a cell there is none to close: `F_SETLK` locks of
one process never exclude each other. Between cells it is not told: both wait
until one ends, frees its lock or gets a signal. A cell that waits can always
be killed and suspended, as one that waits for a pipe.

**A known difference.** Linux fixes the range of an `F_SETLKW` at the call. Here
each look reads `struct flock` again and, for `SEEK_CUR` and `SEEK_END`, takes
the offset or the size of that moment. It shows only if another thread of the
cell moves the offset, or somebody changes the size or that memory, while the
call waits. SQLite asks with `SEEK_SET`, as does Python's `lockf` by default. Fixing it takes a place
in the saved state of a thread.

All that wait for the inode try again, and the first one wins. There is no
queue, so a cell can be overtaken. Alternative: grant the lock to the first
that waits at the moment it is freed. Rejected: that cell may have a signal
to take, or be suspended, and would hold a lock it does not know of.

An entry goes with the cell's mount, so a cell that ends while it waits leaves
nothing. A copy of a cell that waits makes the call again at once, for an
entry of its own.

## D3. Bounds, and who pays

- A holder's locks are merged and split as on Linux: a range unlocked in the
  middle makes two.
- At most **1,024** locks on a cell's own files, and at most **256** of one
  cell in one volume. Past that, `ENOLCK`. Every operation looks through the
  locks of its tables, so the bound is one of time too.
- At most **4,096** in a volume, whoever holds them, as the look is made under
  its lock. With 64 cells of 256 each, 16,384 locks, a look took 29 us and a
  lock 42 us on the development machine; with 4,096, 10 us and 14 us. A list
  for each inode would not help: all of them may be on one file. Cells that use
  up the bound keep the others from locking, which they could do before by
  locking the files.
- At most **1,024** cells wait in a volume at once; a call that would wait past
  that gets `ENOLCK`, as nobody would wake it. What a cell takes away at once,
  as it ends, is suspended or copied, is found in one pass over the locks and
  one over the waits: with 4,096 locks, 256 of them the cell's on 256 files,
  1,024 waits and 1,024 descriptors, the volume's lock is held
  for about 25 us (median), and under 60 us in 99 of 100.
- Freeing a lock takes no memory: the place to wake a cell from is there from
  when it waits.
- **The holder pays.** Locks on own files count as names do
  (`Tables::charged`), 48 bytes for each place in their list, which grows and
  shrinks by 16. A lock with no memory for that gives `ENOLCK` and changes
  nothing. An unlock needs none, unless it cuts a lock in two.
  In a volume, the owner must not pay for what others lock: a cell's first
  lock there adds the room of all its 256 locks and of its wait (12 KiB) to the
  cell's own memory, until the view goes or the cell is suspended. A single amount
  needs no count that follows what others free.

## D4. Between cells

Two cells that write one volume can lock each other out for as long as they
run. They can also overwrite each other's data, so this gives neither anything
new.

**A read-only view gets no locks** (`ENOLCK`). A reader's shared lock would
stop the owner's writers: a cell that may only read could hold the owner up,
and signal to it by taking and leaving locks. Nothing flows from a reader to
an owner today. The other way, telling the reader that it has the lock while
the writer goes on, is a lock granted falsely. SQLite opens a database it can
only read with `immutable=1`. `F_GETLK` is refused too: a reader does not learn
what the owner locks.

A snapshot view is a copy in the receiver's own files: its locks are the
receiver's own.

**`F_GETLK`** says that a range is taken, and by whom only within the cell:
`l_pid` is the cell's own process, 0 for another cell, -1 for an
open description's lock.

## D5. Copies, suspend and resume

The rule: **no program goes on as if it held a lock it has lost.**

| | Locks on own files | Locks on a shared volume |
|---|---|---|
| `fork`, a template's copies | the copy has its own files and, on them, the same locks | the source keeps them; the copy's descriptors that held one fail with `EIO` |
| Suspend and resume, `save` and `load` | `flock` is kept. Byte ranges are **lost** | let go at the suspend, so nobody waits for a cell that may never come back; the descriptors that held one fail with `EIO` |
| `fork(2)` in a crew (`add-cell-processes`) | shared with the child for `flock` and `F_OFD_*`, not for `F_SETLK`, as on Linux | the same |

- **`EIO`** is what a descriptor on a revoked view gives now, and version 22
  already writes one as such (kind 7). It is also what Linux gives on NFS
  after a lock is lost. "Held one" means: the description of a `flock` or
  `F_OFD_*` lock, and for `F_SETLK` every description the cell has of that file.
  Closing and opening the file again works.
- An agent is suspended between turns, when SQLite holds no lock: a database
  that is open and idle goes on.
- **`flock` on own files** is kept in two bits of the description's flags,
  which version 22 writes whole and does not check. `F_GETFL` does not show
  them. An older kernel reads such a snapshot and does not have the lock.
  A saved file is not trusted: bits on a description that is on no regular file
  or directory of the cell's, both bits at once, and two descriptions that
  exclude each other on one inode are refused as corrupt.
- **Byte ranges on own files are lost.** Nobody else can reach those files, so
  the loss is one of order among the cell's own threads. With `F_SETLK` not
  even that, as threads of one process never exclude each other with it. With
  `F_OFD_*`, two threads can hold the same range after a resume. The next
  version of the format can add them.
- When `add-cell-processes` saves a crew, its members do exclude each other
  with `F_SETLK`: its section of the format (version 24) holds the ranges.
- A thread that waits for a lock makes its call again in the copy or after
  the resume.

## D6. Risks

- A program that is suspended in the middle of a transaction on a shared
  volume sees `EIO`, and has to open its database again. SQLite then rolls
  back from the journal. The alternatives are a wait without end for the
  others, or two writers at once.
- A cell that waits is woken at the next look of the scheduler, at worst at
  the end of the time slice of the cell that freed the lock.
