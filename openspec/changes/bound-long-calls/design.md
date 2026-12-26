# Design

## Context

Instructions per unit were counted under `-icount` with a throwaway cell
that makes each call on 32 MiB, on both architectures, with the code of
`bound-file-copies` and of blocking writes. "Largest" is for a cell holding
1 GiB.

Times are measured on KVM with the cell of task 1.1, which makes each call
on 8 MiB (`getrandom` on 16), and scaled to the largest call: the range over
three x86_64 machines of CI (EPYC 9V74 and 7763, Xeon 6973P-C), each the
median of six boots of a release kernel. Where there are two, the first is
of a first call, on frames the guest may never have touched, for which the
VMM takes a page fault, and the second of the shortest of the next two.
Times with "about" are estimates from the instructions, at 3 per nanosecond.

| Call | Unit | x86_64 | AArch64 | Largest in one call | Time |
|---|---|---|---|---|---|
| `getrandom` | KiB | 25,852 | 26,728 | 1 GiB | 2.2 to 3.3 s |
| `mmap`, `brk`, anonymous (2 MiB pages) | 4 KiB | 520 | 202 | 1 GiB | 48 to 80 ms, then 15 to 38 ms |
| `mprotect` over reserved addresses (maps and zeroes) | 4 KiB | 735 | 395 | 1 GiB | 29 to 45 ms, then 16 to 41 ms |
| `mprotect` of 2 MiB pages (steps of 4 KiB) | 4 KiB | 85 | 75 | 1 GiB | 1.0 to 2.3 ms |
| `mprotect` of 4 KiB pages | page | 473 | 415 | 1 GiB | 20 to 44 ms |
| `munmap`, `mmap` with `MAP_FIXED`, 4 KiB pages | page | 364 | 302 | 1 GiB | 15 to 36 ms |
| `munmap` of 2 MiB pages | 4 KiB | 1.6 | 1.3 | 1 GiB | 0.1 to 0.3 ms |
| `munmap` of nothing | GiB | 1.2 | 1.0 | 128 TiB | under 0.1 ms |
| `munmap` in a cell with pages still in its snapshot | page of the snapshot | 82 | not counted | 1 GiB | about 7 ms |
| `write` of new blocks | 4 KiB | 2,444 | 2,488 | 256 MiB | 35 to 75 ms, then 24 to 40 ms |
| `write` over old blocks | 4 KiB | 1,142 | 1,203 | 256 MiB | 16 to 20 ms, then 13 to 19 ms |
| `read` | 4 KiB | 771 | 866 | 256 MiB | 12 to 18 ms |
| `mmap` of a file, its first time | 4 KiB | 2,867 | 2,931 | 256 MiB | 41 to 69 ms |
| the same again | 4 KiB | 758 | 696 | 256 MiB | 4 to 6 ms |
| `ftruncate` to 0, blocks shared with the page cache | 4 KiB | 14 | 16 | 256 MiB | about 0.3 ms |
| last `close` or `unlink` of a file | 4 KiB | 168 | 178 | 256 MiB | 1.2 to 3.1 ms (D5) |
| `writev` of 1,024 entries, 1 byte each | call | 1.1 M | 1.0 M | as shown, plus its bytes | 0.12 to 0.16 ms |
| `getdents64`, 64 KiB | call | 0.9 M | 0.9 M | as shown | about 0.3 ms |

**The host's wait** (EPYC 7763, calls of `getrandom` of 52 ms, the cell held
to one CPU):

- **The cell on another CPU:** a request waits for the end of the call, 52 to
  56 ms.
- **The cell on the host's own CPU:** the host waited 105 ms, two calls in a
  row. A cell gives up its CPU at the second tick of a slice, and a long call
  hides all ticks but one, so the slice went on into the next call.

Two long pieces of work are not calls, and this change does not cover them:

| Host work | Unit | x86_64 | AArch64 | At 1 GiB | Time |
|---|---|---|---|---|---|
| the end of a cell with 4 KiB pages (from `munmap`; 2 MiB pages cost almost nothing) | page | 300 to 360 | 300 | 1 GiB | about 26 to 32 ms |
| the first copy of a cell loaded from a file and resumed lazily: every page still pending is copied in first | MiB | 132,000 | 165,000 | 1 GiB | about 45 to 56 ms |

The second was counted with 64 MiB. Resumed from a snapshot kept in the
kernel, the same copy costs 36,000 instructions in all, as it shares the
frames. Each has an issue: #628 and #629.

**`getrandom` has no cap to follow.** Older kernels returned at most
32 MiB less one byte. On Linux 6.18 one call returned all of 124 MiB, so a
cap here would give a short count that Linux does not.

**A refusal can cost as much.** `mmap` of a file goes past the file's end,
so its length is bounded by memory alone: 1 GiB over a file of one byte, in
a VM of 512 MiB, is refused after 155 M instructions, about 50 ms, spent on
mapping until memory ran out and undoing it (counted on x86_64).

By reading only, not counted:

- **`write` to the console:** 256 bytes a step, no bound. Task 3.1 of
  `complete-blocking-calls` covers it with a fixed 64 KiB; it uses this
  change's look instead.
- **`madvise`** with `MADV_WIPEONFORK`: one translation per page.
- **`poll`, `select`, `epoll_wait`:** grow with the cell's descriptors, which
  its quota bounds.
- **Pipes and sockets:** at most 64 KiB and 256 KiB a turn, then they wait.
- **`clone`** makes threads only; copies of a cell are the host's.
- **`sendfile`, `copy_file_range`, `splice`, `mremap`, `MAP_POPULATE`:** the
  kernel has none.

## D1. A piece, then a look

A call with a long range works in pieces. After each piece that is not the
last it looks once:

- **the host wants the cell:** `CLAIM` holds its number (one load), or
- **its slice is over:** 10 ms have passed since this CPU took the cell. The
  scheduler writes that time already, to charge the cell for its slice, so a
  switch of cells pays nothing for the look.

The second is needed as much as the first. The CPU the host runs on runs
cells too, and there it claims nothing: it waits for the slice to end.

**The bound** depends on where the cell runs:

- **On another CPU, claimed by the host: one piece.** The 5 ms of #619 is
  for this case.
- **On the host's own CPU: a slice.** No cut can make it 5 ms, as the host
  has no way to ask.

A slice ends at its second timer tick, so a cell that only computes keeps its
CPU for two ticks at most, 20 ms. Long calls add one piece to that, however
many come in a row and however short of a slice each one ends. A tick that
comes during a call is pending, and taken on the way back to the cell, before
its next call. Past 10 ms, every call gives up the CPU after its first piece.

Measuring from the call's own start, instead, was tried: a slice could then
hold the rest of one call and 10 ms of the next, 16.8 ms measured on KVM, and
by reading up to two ticks and two such calls, about 41 ms.

If either holds, the call stores its progress (D2), the thread goes back to
its instruction and stays runnable, and the call gives `Outcome::Yield`.
Otherwise it goes on with the next piece. So a call that nobody waits for
is not cut, and pays one look per piece.

Every turn does at least one piece, so a call always ends, however often
the host asks.

| Work | Piece | Most instructions in it |
|---|---|---|
| `getrandom` | 16 KiB | 0.43 M |
| `read`, `write`, `readv`, `writev` on files | 64 KiB, or 1,024 entries | 1.1 M |
| console | 4 KiB | not counted: the device's time |
| memory calls | up to the next 2 MiB boundary | 1.5 M (a file's first `mmap`) |

The bound: **1.5 M instructions between two looks, 0.3 to 0.6 ms** on KVM,
a tenth of the 5 ms that #549 and the parts of `tree-in-parts` take. Freeing
a file's blocks is the exception, 3.1 ms at most (D5). Console steps also
write to a device, whose time is the VMM's.

**Nothing is added to a short call.** Both questions, the clock's included,
sit between two pieces, so a call of one piece asks neither. `syscall`,
`pipe_rtt` and `channel_rtt` must be as on main.

`rhizo-abi` gets the look as one method of `Services`, so host tests can
ask for the CPU at any piece.

## D2. Progress, signals and snapshots

`Thread::done` holds the progress. Two kinds of call use it:

- **Calls that count bytes** (`read`, `write` and their variants, the
  console): the bytes moved, as blocking and volume writes
  have it today.
- **Calls with no count to end with**: the pieces done, with **bit 31** set
  (`Thread::CUT`): 2 MiB units of address space for memory calls, as they
  stop only at a 2 MiB boundary, and pieces of 16 KiB for `getrandom`.
  Counts end at `0x7fff_f000`, so the bit is free. Such a call goes on only
  from a value with the bit; any other it takes as 0.

**Signals.** Today a signal turns `done` into the result of the call. That
is right for a write that waits, and wrong here: Linux does not end a
`munmap` or a `read` of a file at a signal, and a number of pages is no
result. The rule becomes:

- a signal that ends the cell does so between two pieces;
- a thread that faults between two pieces (its code page is gone) enters its
  handler with the call not made: it is made from its start after it. A
  memory call can take that page away itself, or put other code there. So the
  kernel goes on with a memory call itself, and the thread runs none of its
  code before the end;
- any other leaves a thread that is *runnable* with progress to go on. When
  the call ends, the handler runs. If the call comes to wait, for room or a
  disk, the signal ends it there with its count, as it does today.

A count alone does not tell a call that was cut from one that waited, which
a signal ends. So a call that counts bytes is marked when it is cut:
`Wait::Cut`, a state of a thread that can run. The mark goes when the thread
enters the kernel. A fault before that (its code page is gone) ends the call
with its count.

**Snapshots: no new format version.** Bits 29 to 31 never leave memory.
When a cell is suspended between two pieces:

| Call | In the snapshot | Why it is right |
|---|---|---|
| `read`, `write` and the like | the count | The thread goes on from it, as after a volume's wait (D6). With threads beside it, one cut at its descriptor's own offset is saved as a thread that computes, with its count: the others wait for its end after the load too |
| `getrandom` | nothing: made again from its start | the bytes are random either way |
| memory calls | nothing: made again from its start | see below |

A memory call made again takes effect as a whole then, after whatever the
other threads did since the load, as if it had come later: what it took away
goes again, what it mapped is mapped anew. Three things need care:

- **`mmap` with `MAP_FIXED`** never leaves a hole between two turns (D3), as
  another thread may use that memory all the time.
- **`mmap` elsewhere, and a heap that grows,** would meet their own pages. The
  suspend takes these back first, at most what one call mapped, and then need
  not look at them itself. If a copy of the cell shares the tables and there
  is no memory for one of its own, the suspend is refused as one that does
  not fit, and the call goes on and fails with `ENOMEM`.
- **Code that maps other code over itself** is made again from what is there
  by then. Only a program that replaces the instruction it is at can tell.

The suspend does not go on with the call instead: 1 GiB to zero takes far
longer than a suspend, and the host would wait for it.

**Copies of a live cell.** A memory call keeps its progress in a copy, which has the same tables: none of the above is needed.
`getrandom` does not: each copy makes it again from its first byte, and the
cell copied goes on. Kept, the bytes given before the copy would be the same
in the cell and in all its copies, in a call that returns after it. A
program that reseeds because it was copied would trust them, and those in a
wipe-on-fork range would read as zero. The cut call pays for this, not the
copy: a copy starts, as every cell, with a handler of its own (`Abi`), which
says whether a `getrandom` was cut in this cell. The first time one is cut
or goes on there, whatever progress its threads have is another cell's, and
is dropped.

An older kernel reads such a file rightly, as it holds nothing new.

**A count in a file is not trusted.** A file with a `done` above
`0x7fff_f000`, which includes every value with bit 30 or 31, is refused. So
a forged count never makes a memory call start in the middle, past its
checks: without bit 31 that call starts at 0. For a call that counts bytes,
a forged count skips bytes of the cell's own buffer or list, which the cell
could have done itself, and the calls check every address as they do now.

**A list read again.** `readv` and `writev` read their list on each turn, and
another thread can change it between two. The call finds its place by
passing over `done` bytes of the list as it is now. If the list now holds
`done` bytes or fewer, the call ends with its count. So it moves no more
bytes than were left, none twice in the file, and touches no address
outside the list it just read.

## D3. Memory calls keep their meaning

These return no count, so a program must not see that they were cut.

- **Checks come first, over the whole range.** `munmap` walks its range
  today to refuse part of a 2 MiB page. Only the pages at its two ends can
  lie partly outside, so two translations do. `mprotect` with
  `PROT_WRITE | PROT_EXEC` checks every page: its check is cut like its
  work, and a second mark, bit 30, says that the work has begun. Any other
  `mprotect` finds a missing page where it comes to it, as on Linux.
- **`mmap` with `MAP_FIXED` replaces its range part by part**: what a part
  held goes in the same turn as its new pages come. Today all goes first.
  Another thread that reads the range meanwhile without a lock can see new
  memory in one part and old memory in a later one.
  And a part has no use of the memory that later parts give back: near the
  cell's limit, a file mapped over a range that is empty at its start and
  full at its end can find no memory where today it does.
- **A part done is not done again** while the cell stays in memory.
- **Ranges change** at the end of `munmap` and of an `mprotect` that makes
  write-or-execute pages, and at the start of `mmap` and of any other
  `mprotect`.
- **Pages still in the snapshot** go with the part they are in: a copy of the
  cell brings in every one that is left.
- **A failure in the middle.** `mmap` leaves its range empty, as today, also
  in pieces: bit 29 marks the way back. `munmap` and `mprotect` leave what is
  done, as Linux's `mprotect` does.
- **Memory is asked for once**, by the first piece, as `can_map` does now.
  Another cell can still take it before the last, and then the call fails
  as it does today when memory runs out.

## D4. The other threads of the cell

Today a call holds the cell's lock to its end: other threads compute, but
their calls and page faults wait. How much of that must stay depends on
the call.

**Others go on:** `getrandom`, `pread64`, `pwrite64` and the console. Their
progress is only a count. (For the two on files, once a descriptor that is
replaced ends the calls pending on it: D6.) Siblings make calls and take page faults between
two pieces, so a thread that asks for seconds of random bytes no longer
stops them for seconds. The thread gives up the CPU with the cell's lock
free, its progress in its own record: other threads change anything they
like, the buffer included. If they unmap it, the call ends with the bytes
given so far.

**Others wait:**

- *memory calls*, or a thread could map inside another's `munmap`, and lose
  part of it;
- *`read` and `write` at the descriptor's own offset*. The offset has moved
  by the part done, and the call finds its start from it. A sibling that
  reads on the same descriptor meanwhile would shift the rest. Linux makes
  the sibling wait too. These last tens of milliseconds at most.

While such a call is cut:

- choosing a thread of the cell gives that one first;
- on several CPUs, a sibling that makes a call goes back to its
  instruction, runnable, and its CPU takes the open call instead;
- a **page fault** of a sibling does the same: the thread goes back to the
  instruction that faulted, and faults again, or not, once the call ended.
  It is not looked into first, as the hole it met may be the call's;
- a **signal** for a sibling waits: its frame could be written in the range.

The mark is the thread's identifier, in the cell's threads. A copy has it
too, as its tables are as far. In a snapshot it is gone with the progress
(D2), and set again for a `read` or `write` with its count.

The kernel goes on with a `read` or `write` at the own offset itself, as with
a memory call. If that call comes to wait for a disk, the mark is gone and
the others go on, as they do today.

**A limit: other writers' bytes between two pieces.** Linux keeps one `write`
to a file whole against another. Here a `write` of more than 64 KiB (a print
of more than 4 KiB) that is cut keeps out only calls that wait for its end:

| Writers of the same bytes, or of the same end of the file | Can they mix? |
|---|---|
| Two threads of a cell in `write` or `writev`, on one descriptor or two, `O_APPEND` or not | No: the second waits. Yes once the first waits for a disk half way, as before this change |
| `pwrite64` beside any of them | Yes |
| Two prints | Yes |
| Two cells on a shared volume | Yes: the mark is of one cell |

No byte is lost or written twice, and an append goes on at the end the file has
by then. Processes that share files will be cells of their own, so the last row
will hold for their logs too: an open question of `add-cell-processes`.

This is looked at where a cell has several threads and takes its lock
already, and at each turn of a cell. It comes with the memory calls
(task 2.1), the first to need it.

## D5. What is not cut by a piece of the range

- **A file's blocks.** `ftruncate`, the last `close`, `unlink`, a `rename` over
  a file and an `open` with `O_TRUNC` free them whole. All the files of a cell
  hold 256 MiB at most (`DATA_MAX`), so that is the most one call frees, and
  several calls in a row free no more. Last `close` of a removed file, release
  kernel, KVM, eight times on each machine (four boots); AArch64 was not timed:

  | Machine | 64 MiB | 240 MiB | 256 MiB, scaled |
  |---|---|---|---|
  | EPYC 7763 | 0.27 to 0.39 ms | 1.1 to 1.4 ms | 1.2 to 1.5 ms |
  | Xeon 6975P-C | 0.51 to 0.55 ms | 2.1 to 2.3 ms | 2.2 to 2.5 ms |
  | EPYC 9V45 | 0.59 to 0.66 ms | 2.3 to 2.9 ms | 2.4 to 3.1 ms |

  This is under the 5 ms of #619, so it is not cut. A cut would need a list of
  blocks on their way out in the cell's files, counted, freed before a suspend
  or a copy, and calls that end after their result is known, to take 3 ms off
  the longest wait of a cell that gives up 256 MiB at once.

  **When to look again:** if `DATA_MAX` is raised past 384 MiB, or a slower
  machine passes 5 ms. A file system in memory shared by several cells frees
  under its lock, which the others then wait for just as long.
- **Pages still in the snapshot.** `munmap` looks at every one of them on
  each call, whatever its length. They are sorted by address, so it looks
  only at those of its range (task 2.1). In a cell with a memory limit
  a page is marked when the limit counts its frames, and an unmapping takes
  off those of its range that have the mark. A page table is taken off with
  the last 2 MiB of its pages if one call drops them all. One that several
  calls empty stays counted until the last page is restored or dropped: at most one
  frame in 512, and never too few.

## D6. A descriptor closed or replaced under a call

**The fault (#634, fixed by task 0.1).** A call that waits is made again
from its instruction, and looks its descriptor up again. If thread A waits
in `write(5, secret)`, and thread B closes 5 and opens a socket that gets
number 5, A's call sends its bytes to the socket. A `read` takes another
file's bytes the same way, and `accept` another socket's connection. Linux
does not: the call keeps the file it started on.

Cutting `pread64` and `pwrite64` would add calls to which this can happen.
So it is fixed first, in a change of its own (task 0.1).

**The rule.** When `close`, `dup2` or `dup3` frees or replaces a number, every
other thread of the cell with a pending call on it ends that call there:
with its count if it moved bytes, with `EBADF` if not, as if the close had
come first. Pending means waiting, or woken and not yet back in its call.

- **No byte goes elsewhere**, ever: the call never looks the number up
  again. It can end sooner than on Linux, where it would go on with the old
  file. A program that closes a descriptor another thread is using cannot
  count on more.
- **Which call it is** is read from the thread's registers, as its call
  would be: number and arguments (`Sys::uses` lists the calls).
- **The thread ends its call itself**, at its next entry to the kernel. The
  one that closes only marks it, before it closes: a woken thread may run on
  another CPU already, with its registers there. The cell lock puts the mark
  and the call in an order.
- **With `O_SYNC`**, a call that moved bytes waits for their commit before it
  waits for room. If the close comes during that commit, the thread sleeps
  on, and the call returns its count once the commit is durable. So no
  count of bytes that a power loss would take back reaches the program, or
  a handler. Every other pending call has durable bytes only.
- **The mark outlives the other threads.** The one that closed may end
  before the marked one enters the kernel, and leave the cell with one
  thread: that thread looks at its mark all the same.
- **A signal handler** never sees the mark. A signal that comes after it
  waits for the call to end. A thread that faults before it makes its call
  again (its code page is gone) enters its handler with the call over. A call
  that a handler interrupted before the close is made afresh after it, with
  `SA_RESTART`, on the file the number names then. Linux does the same.
- **Calls with a directory's descriptor** (`openat` and its kind) end too,
  even with an absolute path, where Linux does not use the number. They wait
  only for a volume's disk. To tell them apart would mean reading the path in
  another thread's call.
- **Woken and not yet back** looks like a thread that computes: both are
  runnable. A thread that has not made its call yet must not be ended, as
  its call may rightly mean the new file. So a wake marks the thread, and
  its next entry to the kernel clears the mark. Only cells with several
  threads mark or clear.
- **A call cut between two pieces** (`pread64`, `pwrite64`, the console) can
  run and was never woken. Its mark is `Wait::Cut` (D2), and a close ends it
  as a woken one. With `O_SYNC` its bytes are made durable at each cut, as before
  a wait. One at the descriptor's own offset cannot meet a close: the others
  wait for its end.
- **In a snapshot** a marked thread is saved as one that waits on descriptors,
  with the deadline it had. The format has that wait already, and a cell new
  to the scheduler makes all such calls again. A thread waiting for a disk
  is saved the same way: today it is saved as one that computes. So the rule
  holds after a load too, with no new format version. A call a close ended
  is saved as over, its result set.
- **`epoll_wait`** ends too when its own number is replaced: it could take
  events of another instance, and some events are given only once.
- **`poll` and `select`** need nothing. They read their list again and may
  answer for the new file, which is true of that number when they answer.
  They move no bytes. An `epoll` list drops a file at its close.

A cell with one thread cannot close under its own call, and pays nothing.
The other calls on descriptors do not change: the work is in `close`, `dup2`
and `dup3`, of cells with several threads.

## Alternatives

- **Return short from `read`, `write` and `getrandom`** (named in #619). A
  regular file never gives a short count on Linux before its end, and
  programs that rely on it lose data: the reason for blocking writes.
- **Interrupts taken inside calls.** The kernel would need every lock and
  global to stand one, for a few long loops.
- **Lazy anonymous memory** makes `mmap` short, and moves the work to page
  faults. It changes what a cell pays at each first touch and how memory is
  promised: a decision of its own.
- **Pending calls keep their file**, as on Linux. The file would need a holder
  that is not a descriptor, in snapshots and copies too: a format version,
  and work at every wait.
- **`munmap` made again from its start.** The part already done is a hole,
  passed quickly, but another thread may have mapped there: it would lose
  its memory.
- **A fixed budget per turn, without a look** (D3 of
  `complete-blocking-calls`). A long call then loses its CPU also when
  nobody wants it.
