# Design

This change builds on `add-signals` (cited as `S-Dn`) and on the cell
hierarchy (`add-cell-hierarchy`, cited as `H-Dn`). It was written before
signals, `bound-long-calls`, `bound-file-copies`, `count-inherited-memory`
and `count-kept-file-pages`, and rewritten against main 19c5fda, by reading:
nothing in it was measured unless a figure names its source.

**Words.** A **crew** is a cell and the processes that come from it. The cell
it started with is its **lead**. (The first version said "family";
`count-inherited-memory` uses that word for a cell and its forks, in code that
is merged.)

**The rule everything rests on: a crew is one party.** Its processes share
files, budget and authority, and the kernel promises no isolation between them
beyond their memory. Whoever needs a tool kept apart uses a child cell, not a
process.

What the coordinator decided is listed at the end.

## D1. A process is a cell

Rhizo already has every piece a process needs: a copy-on-write fork of a whole
cell that shares page tables, numbers inside a domain, and programs started
from a cell's files. So:

- **A process** is a cell made by `fork`, `vfork`, `clone` or `clone3` (D2),
  in its parent's domain. Its pid is its number there.
- **`execve`** replaces the program of a cell in place (D4).
- **Who may**: a node flag, `procs`, in `rhizo-cap`'s tree, given when a cell
  is made and never later: by the host (`rhizo run --procs`), or by a cell's
  `spawn` request if the requester has it. Every process has it. Without it
  the calls that make a process return `ENOSYS`, as today. `execve` needs no
  flag: it makes no cell and gives none.

A cell with the flag is a lead from its first instruction, but has its account
and its files as any cell has them while it is alone. The first process it
makes gives it an account and puts its files behind the crew's lock (D5): the
tables stay where they are, and only the half that is the lead's own moves.
They are a cell's again when it is alone and something needs them whole, as a
suspend does. So a lead without processes costs what a cell does, all that
holds a cell's files knows one that is alone, and a cell without the flag has
nothing new to look at but which of the two its files are, once a call.

**The place in the tree is flat.** Every process of a crew is a child of the
lead's node, whatever process made it. The parent that `getppid` and `wait4`
speak of is kept in the process record (D7).

- `make` in `make` is not bounded by the depth of the tree (16). Only a lead
  that is itself at depth 16 cannot fork (`EAGAIN`).
- An orphan changes its parent in a record. Its node does not move, so nothing
  can refuse it.
- The lead's children, processes or not, are at most 1,024 (`CHILDREN_MAX`).
- The node of a process has nothing of its own: no limits, the default
  policies, no children, and it always ends with the lead. It takes one
  descendant of the lead's limits. Whatever would give it more, move it or copy
  it is refused with `EBUSY`, and so is a grant it would hold or that names it.

Alternatives:

- **A process table inside a cell.** Rejected: a second kind of isolated unit,
  with its own scheduling, accounting and snapshots.
- **Processes only through the kernel endpoint's `spawn`.** Rejected:
  unmodified programs call `fork` and `execve`.
- **Nodes that follow the parents.** Rejected: 15 nested processes at most, and
  orphans that move in the tree, each with its subtree.

## D2. Which clones, and why

The supported subset is what the four target programs use, read from
their sources and from glibc's:

| Call | Flags accepted | Who needs it |
|---|---|---|
| `fork` (x86_64), `clone(SIGCHLD)` (AArch64 glibc's `fork`) | `CLONE_CHILD_SETTID`, `CLONE_CHILD_CLEARTID`, `CLONE_PARENT_SETTID`, any exit signal 0–64 | `bash`, `git` (`start_command`), CPython's `os.fork` and `_posixsubprocess` without `vfork` |
| `vfork` (x86_64), `clone(CLONE_VM \| CLONE_VFORK \| SIGCHLD)` with a stack | the above, `CLONE_SETTLS` | CPython's `_posixsubprocess` (3.10+), `gcc`'s `pex` (`vfork` or `posix_spawn`), glibc's `posix_spawn` |
| `clone3` | the same, plus `CLONE_CLEAR_SIGHAND`; `stack` and `stack_size` | glibc 2.34+ `posix_spawn` tries `clone3` first |

Refused:

- `CLONE_VM` without `CLONE_VFORK` and without `CLONE_THREAD` (a process
  sharing memory): `ENOSYS`, so a library falls back as it does on a
  kernel without it. None of the four programs does this.
- `CLONE_FILES`, `CLONE_FS` or `CLONE_SIGHAND` without `CLONE_VM`,
  `CLONE_PARENT`, `CLONE_PIDFD`, `CLONE_PTRACE`, `CLONE_UNTRACED`,
  `CLONE_IO`, `CLONE_NEW*`, `CLONE_INTO_CGROUP`, `CLONE_SYSVSEM` alone,
  an exit signal above 64, a `clone3` `set_tid`: `EINVAL`.
- Past the crew's descendant limit, or under a subtree that is being
  ended or suspended (`tree-in-parts`): `EAGAIN` (Linux's
  `RLIMIT_NPROC`; `bash` retries, then reports). Past its memory:
  `ENOMEM`.

**`vfork` is a copy, not shared memory.** The child is a copy-on-write
copy, exactly as `fork`'s, and the parent's calling thread waits until
the child calls `execve` or ends, as POSIX requires of `vfork`. The
child's writes before `execve` stay in the child. Every documented use
of `vfork` (only `execve` or `_exit` after it) behaves the same; the
copy is even safer, since a child cannot clobber its parent's stack.
The one known difference: glibc's `posix_spawn` child reports an
`execve` failure by writing the error into the parent's memory; here
the parent does not see it, so `posix_spawn` returns 0 and the child
exits with 127 (glibc's `SPAWN_ERROR`), which callers see through
`wait4`. `gcc` and `subprocess` then report a command that failed
instead of one not found; CPython's `_posixsubprocess` reports through
a pipe and is not affected. A copy is cheap: page tables are shared
(spec `fork`).

Alternatives:

- **A `vfork` child as a thread of its parent** until it calls
  `execve`, with its own descriptor table. Exact, but a second kind of
  thread whose calls use another cell's files, while the parent's other
  threads run on other CPUs. Rejected for minimal code; it can replace
  the copy later behind the same calls if a program needs the error
  back.
- **`ENOSYS` for `vfork`**. Rejected: CPython and glibc would fall back
  only in some paths (`clone3` returning `ENOSYS` falls back to
  `clone`, which would still need `CLONE_VFORK`).

## D3. `fork`: the native copy, of one thread

The host serves a process clone, as it serves the kernel endpoint's `spawn`,
because it needs the tree and the scheduler:

1. `rhizo-abi` (`process.rs`) checks the flags, gives the kernel the thread's
   number and what it asks for (`Fork`: exit signal, stack, TLS, the `tid`
   pointers), makes the thread wait (below) and returns `Outcome::Block`. The
   kernel queues it with the cell and sets `ASKED`, the flag the host's loop
   tests already.
2. `Host::serve_requests` (`asks.rs`) takes it as one more request, within its
   bounds (64 requests or 5 ms in one look). `Host::copies(id, 1, false)` makes
   the native copy. What it returns has not run yet, so it is changed there
   (`Abi::starts_as`): only the calling thread stays, renamed to the child's number, with
   result 0 and the stack, TLS and `clear_tid` the call gave; pending signals
   and the timer go; wipe-on-fork ranges read as zero. It is entered under the
   lead in mode `crew` (D5).
3. The parent's thread gets the number (with `CLONE_PARENT_SETTID` written) or
   the error. For `CLONE_VFORK` it goes on waiting for the child's `execve` or
   end.

So `host.rs`, `sched.rs` and `snapshot.rs` do not change, and `copies` gets no
new argument.

**One process is one step of the CPU that answers**, and the time of the cell that
asked, a refusal too: past its cap it waits as after any other answer. The step does
not grow with the cell's memory, whose page tables the copy shares. In the in-kernel
tests' build, not optimized, one CPU, counted in instructions:

| Cell's memory | The host's `fork` | A process | The first after a resume, at once and lazy |
|---|---|---|---|
| 1 MiB | 35,000 to 37,000 | 81,000 to 619,000 | 592,000 and 1,229,000 |
| 16 MiB | 41,000 to 57,000 | 231,000 to 476,000 | 457,000 and 521,000 |
| 64 MiB | 41,000 | 485,000 to 550,000 | 466,000 and 584,000 |

So it is 2 to 17 times the host's `fork`, and 34 times at the most, after a lazy
resume. The time it took counts in the look as any request's does: past 5 ms the look
ends with it.

**The wait is of its own kind**, `Wait::Reply`: ended by the reply or by a
signal that ends the cell, by nothing else. `Wait::Sleep` will not do: a
handled signal ends it with `EINTR`, and a `fork` that did make a child would
say it failed. A signal with a handler stays pending until the reply, as on
Linux, where `fork` is not interrupted and a `vfork` parent waits until the
child lets it go.

The thread is back at its system-call instruction meanwhile, and past it with the
answer. So a `Wait::Reply` before the copy is made is not recorded: a cell
restored without its answer asks again. A `vfork` parent's is (D12).

Alternatives:

- **Copy on the cell's own CPU, inside the call.** Rejected: the copy enters
  the tree and the scheduler, whose locks every CPU would then take in a call.

## D4. `execve`: a new program in the same cell

`execve(path, argv, envp)`, and `execveat` with `AT_FDCWD` or with an empty
path and `AT_EMPTY_PATH`. It changes the calling cell only, so it runs **in the
call, in the caller's own time**. On the host's loop it would hold the host for
a whole load: 12 to 14 ms for `python3` on x86_64 (`count-kept-file-pages` D4),
where one look may take 5 ms.

**In steps.** The load gives the CPU back as other long calls do
(`bound-long-calls` D1): after each piece of at most 512 pages it looks whether
the host wants the cell or its slice is over, and if so returns
`Outcome::Yield` and goes on at its next turn. The space being built, with the
strings in it, and the place reached are kept in the cell's `Abi`, in no
snapshot. A
suspended cell drops them, and once resumed makes the call again from its start;
so does a copy, while its source goes on. The old program is whole, so nothing
is lost but time.

*There is no bound on how often a load starts again*, and none is needed. It
takes a suspend before each 12 to 14 ms of the cell's own CPU time (`python3`)
to keep one from ending. Only the host or a cell that controls this one can do
that, and either can stop it for good by leaving it suspended. The kernel's own
parking takes cells that wait, and this one runs. Each turn costs the cell its
own CPU time, and a CPU limit counts it.

**The old program stays runnable until the new one is whole.**

1. Take the file's record as it is now: a write to the file meanwhile makes
   blocks of its own, so the load never sees half of it. Read `#!` as Linux
   does: the interpreter, at most one argument, one level (deeper: `ENOEXEC`).
2. Copy the strings straight into the new space's stack (`E2BIG` past 2 MiB in
   all, pointers included, or 128 KiB in one string, as on Linux). They take no kernel memory of their
   own, and giving the new space up gives them back. Each is measured and copied
   once: the copy is as long as was measured and gets its end from the kernel,
   so one that changes in between, in memory another cell shares, cannot pass
   the limit nor lack its end; one that got a zero inside is `EFAULT`, as it
   would be two arguments. A page that is not there yet is brought in or is
   `EFAULT`; nothing here waits.
3. Build the new space: segments, interpreter, stack. Everything that can fail
   is done here, and every failure returns its errno (`ENOENT`, `EACCES` for
   what is no regular file, `ENOEXEC`, `ENOMEM`, `E2BIG`) with the partial space
   given back. Files keep no mode (`stat` says 0644 of each), so no execute bit is
   looked at: a text file is `ENOEXEC` where Linux says `EACCES`. Last, the
   call asks for what closing the descriptors needs (below).
4. **The change**, which cannot fail and asks for no memory: the cell gets the
   new page table and registers, close-on-exec descriptors close, handlers go
   back to default, the alternate stack goes, and so does what described the old
   space (write-or-execute and wipe-on-fork ranges, what a lazy resume had still
   to bring in, the deadlines of waits). `/proc/self/exe` is the new
   program's file from then on, told by the file the load held and not by its
   path: the call may have named a descriptor, and the host may have written the
   file meanwhile. The old one is let go.
5. **The kernel lets go of the old space** and frees it as it does an ending
   cell's: today in one go, and in steps of 512 references once
   `free-in-pieces` 2.5 is in. Until then a cell with much memory holds the CPU for
   it, as one that ends does. The new program has not run yet.

**The change of address space.** The cell keeps its tag (PCID or ASID), so old
entries under it must go. The slice does it, in an arm of its own for a new
`Outcome::Replace`, in this order:

1. `release_user`: the CPU leaves the old tables before they are freed. Without
   KPTI an x86_64 kernel runs on them. On AArch64 this also drops the ASID's
   entries on every CPU.
2. The old space is freed.
3. `live.clean = 0`: no CPU is clean, so each one flushes the tag as it next
   enters the cell. That is the path a new holder of a tag takes today, and it
   works with KPTI, where the kernel cannot flush the cell's PCID itself: of the
   two tables only the cell's changes, and it is loaded with the flush.

The value the slice sets after other calls that shrink a space
(`flushed_by_kernel_on`) would be wrong here: it says this CPU is clean, which is
true only where the kernel flushed page by page.

**The CPU's state.** The registers are those `start_at` makes for a fresh cell:
general registers, flags and TLS base zero, vector and x87 state initial. But the
CPU still holds the old program's vector registers, and at the end of a slice
they are saved into the thread. On one CPU that save asks nobody whether they are
still its own, so the new program would read the old one's values at its first
vector instruction. The same arm therefore gives them up first (`FP_STALE`) and
saves nothing.

So **`slice.rs` does change**: one arm. The first writing of this design said it
did not.

**What closing takes.** At most 1,024 descriptors, closed in one walk:

| What closes | Asks for memory today | Takes long today | Here |
|---|---|---|---|
| Any, in a cell that shares its tables with a copy | A copy of the tables | No | Asked in step 3: the cell makes the tables its own, if a descriptor is to close |
| A pipe's last end, a descriptor in an `epoll` list, when the object is shared with a copy | A copy of the object | Each close walks every `epoll` list | Asked in step 3; one walk of the lists for all the descriptors |
| The last reference to a removed file | No | Its blocks, some 180 instructions each (`free-in-pieces` D1) | Its record leaves the table in step 4; the blocks are freed in step 5 |
| A file in a view | No | As above, under its volume's lock | As `close` does today |
| A socket | No | No: a listener's queue is at most 4,096 long | Released after the files, as after any call |
| A channel, a cell handle | No | No | The grant is dropped at the end of the call, as today |

The lists that note what was closed can grow by a few words of the kernel's heap,
as with any `close` and at the end of a cell, which cannot fail either; those of
the cell's own files are given their room in step 3.

Kept: number, domain, parent, crew, budget and CPU time used, group and session,
the other descriptors, the signal mask, pending and ignored signals, the timer,
the CPU profile, the copy generation, and `exposed`, the mark of a cell that may
hold a secret. `execve` changes the fields of the cell it runs in. It never puts a
fresh `Cell` in its place, which would clear that mark. A `vfork` parent is let
go at step 4.

**A load that does not end.** A cell that ends or is killed, and one that is
suspended, gives the unfinished space back through its own meter, before its
`Abi` goes.

**The files a load holds.** A record keeps its blocks alive after the file is
removed or rewritten. With one thread nobody but the host can do that meanwhile,
and the cell's table counts them. In a crew another process can, and a crew could
so keep more than its limit. There the load counts the blocks of its files itself,
from its start to its end, like a copy of them: a crew near its limit gets
`ENOMEM`. Blocks of files the host published are counted to nobody, as always.

**Memory.** Until step 5 the old and the new program are both charged, so a
cell near its limit gets `ENOMEM` where Linux would pass. Pages of files the
host published are shared and charged to nobody. Those of any other file are the
cell's own copies.

**A private program started twice is loaded twice**, by the rule of
`count-kept-file-pages` D1. A fork is not affected, as it shares pages. That
design measured the second start 6 to 7 % dearer for `python3` and about 90 %
for a small program (0.4 ms on x86_64). Nothing is shared within a crew now.
Tasks 9.4 and 9.7 measure it with `bash` and `gcc`; if it matters, a crew is the easiest
place to share, as its account counts a frame once however many processes map it
(D5).

**Several threads.** The first version serves cells with one thread, which every
forked child is; with more, `ENOSYS`. Task 6.3 adds them: the others go on
until step 4, which first takes them off their CPUs and ends them.

Every cell may call it, with `procs` or without: it takes nothing but the cell's
own memory and time. So an image whose entrypoint ends in `exec` runs before
there are crews.

**Modules.** What is signed and approved is a module's contents by digest, its
entry, limits, egress and delegated policy (`cell-modules`). That says what the
cell starts as and what it may reach, not which of its bytes run later: code in
it can already map any of its files executable, and can write any bytes to
anonymous memory and run them there (`node-jit`), a program loaded by hand
included. `execve` reads the same files, asks no permission `mmap` does not, and
changes none of what was approved: the cell keeps its number, label, handles,
limits, egress, policy and `exposed`. So it gives a module nothing new. The
difference is that the kernel does the loading, with the checks every program
gets.

Alternatives:

- **`execve` served by the host.** Rejected for its time, above.
- **`execve` as a new child cell.** Rejected: the new cell would have to take
  over number, descriptors and place in the tree.

## D5. What a crew shares

### Files: one table, one lock

A live volume at `/` cannot do this: `Tables::share` refuses the root, a tree
that holds `/run/rhizo` or a view, and one with a Unix socket name; a volume
holds no view; and offsets belong to each cell.

Instead `rhizo-fs`'s `Tables` is split in two:

| Shared by the crew | Of each process |
|---|---|
| inodes and mounts (views and volumes included), `/run/rhizo`, open descriptions with their offsets and flags, pipes, event counters, `epoll` instances, socket descriptions | descriptor numbers with their close-on-exec flags, the working directory (its place in a live view too), the file its program runs, the limit on descriptors |

A `fork` copies the right column and counts one more reference to each
description. That is what Linux does, also for `epoll` instances and event
counters, which the first version copied. `{ echo a; /bin/echo b; echo c; } >
out` works because the offset is in the description. The child's files can be
mapped and started as the lead's: it is the same tree.

**The right column is one field, `Own`, of `Tables`.** Every call goes on reading
and changing one `Tables`. A process of a crew keeps its `Own` beside the lock:
taking the lock swaps it into the shared tables, and letting go swaps it back, a few
words each way and nothing allocated. The tables behind the lock are reached only
through a function that is given the piece of the call to make (as a volume's are),
so there is one way out. A process is of a type of its own (`rhizo_fs::Process`), not
an `Fs`: between two pieces nothing can read it as a cell without files, for there are
no tables to read.


- A piece never ends the process: it returns what is to happen, and the process
  ends after its own half is back with it.
- Nothing stops it half way: the kernel runs with interrupts masked, and a process
  is stopped, or its cell killed, between two pieces.
- A panic in the kernel stops the machine (`panic = "abort"`), so nobody reads the
  shared tables afterwards.

**Where the others work and what they run.** A call finds only its own half in the
tables, but must not free the directory another process works in, nor write the
program it runs. So each process of a crew holds both as descriptions that no
descriptor names, marked as such. Then what looks at the open descriptions sees them
already: a removed directory or program stays while it is held, and a view made or
taken away under a process puts it where it puts any other open file (back at the
mount point, when the view goes). A process reads its working directory from there as
its piece begins, and moves it as the piece ends. They do not count among the crew's
open files, and `write` to a file that has one is `ETXTBSY`. A directory another
process works in can be removed, as on Linux; that process then finds nothing there,
and `getcwd` is `ENOENT`. Its own it still cannot remove (`EBUSY`, as today).

**An `epoll` entry names a description,** beside the number, as on Linux: a process
that closes its number takes nobody's interest away, and the entry goes with the
description. In a cell of one process an entry goes when its number is closed, as
today, also after a second process came and went.

**A record lock** (`F_SETLK`) is held by the cell and the process; `flock` and
`F_OFD_SETLK` locks by the description, as before.

**How many descriptors.** What the host allows (`Quota::files`) is the cell's, not
each process's: N processes would hold N times as much. The number is
the same in every process's half, and bounds too the **open descriptions** of the crew, as its sockets are
bounded already; past it, what makes one fails with `ENFILE`. It also
bounds each process's descriptors, as `RLIMIT_NOFILE` says (`EMFILE`). Descriptors
are not added up over the crew: one more for the same description is
12 bytes of the crew's memory, and a sum would refuse the `fork` of a program with
many files open, which Linux does not. No program can lower its own number today; if
one may later, that is the process's, below the crew's.

The crew's bound is looked at only while the crew has more than one process. No
description outlives its last descriptor: a call takes its descriptor again when it
goes on, `SCM_RIGHTS` moves handles and never a description, a mapping holds the
pages and not the file, a connection not yet accepted is a socket without a
description, and what the host holds of a cell's input is an end of a pipe. So one
process has at most as many descriptions as descriptors. It may still have more than
the number allows, when the host lowered it under open files: today it can then
close a low descriptor and open again, and it goes on so. A crew in that state gets
`ENFILE` until it has closed enough.

**Pipes stay in `rhizo-fs`.** All processes reach the same buffer, so none moves
to `rhizo-net`. End of file, `EPIPE` and `SIGPIPE` come from the count of
descriptions, as today. What is missing is waking another cell: beside the
shared tables are the numbers of the processes that wait. The next change of any pipe,
event counter or `epoll` instance names them all, once, and each looks again, as the
threads of a cell do today. The names are taken after the lock and handed to the
sockets' list of woken cells (`Net::drain_woken`), which the scheduler reads already.
A process waits only if nothing changed since it looked, which is asked in one hold
with entering its number; both lists have places for all from the `fork`.

**The lock** is one spinlock for the shared part. It is not the one of the process
records (D7): there are two, and no path holds both. The order of all of them:

> cell or host → `SHARING` → process records → sockets → files' shared half →
> views' table, disk and its store → a volume → frames

Files come after the sockets because a call that has used a socket keeps the
sockets' lock until it ends and may then change its files (`accept`, a handle
received). So nothing may take the sockets' lock while it holds the files': sockets
whose last descriptor closed, and processes to wake, are handed on after it is let
go. Nor may it take the scheduler's, under which input is put in the files of the cell
it is for (`Stdin`). None does: a piece is code of `rhizo-fs`, which knows of no CPU,
clock or scheduler, or a closure of the kernel that asks it. It reports nothing and
sets no timer, and whom to wake it only writes down (`Crew::woken`), for `wake_others`
once the lock is let go. The kernel of the in-kernel tests looks at every lock it
takes, and panics at either of the two under this one. The rules of this one:

- **Nothing is charged while it is held, nothing waits for room, and no file block is
  allocated**, so nobody waits in it for what a limit set aside (#399). An operation
  that needs blocks says so and changes nothing (`Error::NoMemory` with what it
  needs, `bound-file-copies` D1). The caller charges and allocates outside, and
  makes the operation again with the blocks in hand. If the need grew meanwhile,
  it goes round again. Small tables may grow under it, as under a volume's lock: a
  name in a directory, a longer list, counted beforehand. The heap's lock and the
  frames' are taken under it, never the other way.
- **No path holds it over 5 ms**, and most hold it a few microseconds. The longest:

  | Under the lock | At most | Takes |
  |---|---|---|
  | A list that grows is copied | 65,536 slots, a file of 256 MiB | 66,442 instructions |
  | The table of files grows | 16,384 slots | 17,004 instructions |
  | `read` or `write`, one piece | 64 KiB | 2 µs |
  | `getdents`, one buffer | 64 KiB | 9 µs |
  | `getdents` after a seek into the middle | 16,384 names walked | 0.35 ms |
  | `getcwd`, the whole call | 16,384 names walked | 36 µs |
  | A path resolved | 4,095 bytes, and 16 KiB of links' targets followed | 0.45 ms |
  | A file cut or removed, its blocks put aside | 65,536 blocks, a file of 256 MiB | 0.4 ms |
  | The tables copied for a copy of the crew | 16,384 names, 1,000 descriptors | 0.1 ms |

  The first two are of the release kernel, counted under `-icount`; the others are of
  a release build on a loaded host. `getcwd` looks through each directory of the path
  for the name of the next one, but a cell has at most 16,384 names in all, so many
  directories cannot each be full. A path is one hold, so no directory moves while it
  is resolved; a call with two paths holds the lock for both
  (`rename` of a directory at the end of two such paths: 0.21 ms). What takes longer
  goes after the lock: freeing 250 MiB of blocks takes 10 ms.
- **It is held for one piece of one call, never across a wait** or a return to
  the scheduler.

**How a system call reaches the files.** `rhizo-abi` gets one more type from the
kernel, as for sockets and pages: the cell's files, with `look`, which gives a piece
the tables to read, and `on`, to change. For a cell without `--procs` they are its
`Fs`, as today; for a process they take the lock. The kernel chooses once for each
call, and the calls are compiled for both, so no access of a cell that is no crew has
a test in it.

- *Not one in the other.* Both borrow the process's files for themselves, so a piece
  that takes the lock again does not compile.
- *Two holds are not one.* Between a check and what it decides another process may
  come. The two go in one piece; where they cannot, the second looks again.
- *Sockets are asked outside.* `poll` and `epoll_wait` ask the sockets while they walk
  the files, which in a crew is the wrong order. A process takes from the files what
  to ask, lets go, and asks. It joins the sockets' queues with the look at them, under
  their lock, as today; and it goes among those that wait for the files only if they
  did not change since the first hold, its own pieces apart; else it is woken at
  once and looks again. So what gets ready in between is seen.
- *A one-shot entry of `epoll` fires for one.* Of several processes that wait with one
  instance, the one that takes the event in its piece has it; one whose memory cannot
  take the answer gives it back.
  A call whose events others all took looks again. Only calls of the same crew
  can make it look over and over, by asking for an event again and taking it; it
  gives up the CPU at the end of its slice, and looks again when it runs next,
  with the time it may wait still counted from its start.
- *So does an edge* (`report-edges-once`). It is noted as reported in the hold that saw
  it. One whose memory cannot take the answer moves the count of changes, which makes
  every note void and wakes who waits.
- *A pipe gives bytes only to pages that are there.* A read looks at them in the same
  hold. A missing one is brought in outside and the read starts over, so no other
  process reads in the middle of it.

**What a call counts is what its pieces changed.** A call counts against the memory
limit the difference between two readings of what the files hold. In a crew another
process may change them in between, and both would count it. So each process adds up
what its own pieces change, measured under the lock, and its readings are of that sum.
The same goes for what is copied of files that others hold (`bound-file-copies`): what
an operation asks to copy, the room it is given and the bytes counted for it are the
process's own. If another process has made a copy by the time a piece begins, this one
makes none, and its bytes go back. So do those of names that both counted. One copy is
counted once.

**No file block is allocated or freed under the lock.** A piece that may add or copy
a block finds one set aside by its process before the lock was taken. The blocks and
the records of files that it lets go of, of a volume too, are put aside and freed after
it. Only without memory for a place in that list are they freed under
the lock. A cell that is no crew sets nothing aside.

**What a process lets go of is its own to release**: the sockets and the entries of
`/run/rhizo` whose last reference its piece took. So they are released when its call
ends, whatever other processes do meanwhile.

**A check in one piece and what it decides in another.** `write` and `ftruncate` count
a block, or its copy, before they change the file. In a crew the change looks again,
and if it needs more than was counted it changes nothing and the call starts over. Once
its slice is over the call gives up the CPU instead, and is made again from there. A
name made for a socket that then refuses it is removed only if it is still that
socket's. The rest are harmless:

- The room for a file lock is the most any lock takes.
- `F_SETLK` from the offset or the end takes it as it was when the call began, as Linux
  does.
- An entry of `/run/rhizo` is only a name: the handle is looked for in the cell's
  grants when it is opened, with its rights.
- What a number names, and its kind, asked before most calls act: the numbers are the
  process's own, and a description keeps what it is open on. Only a view that is
  revoked changes it, and then the act itself answers `EIO`.
- Close-on-exec of a new descriptor, for the same reason.

**A copy of a crew's files has tables of its own.** A cell alone is copied by
reference: source and copy share the tables until one changes them, and that one makes
its own. In a crew that would be the next piece of any process, with the lock held and
nothing counted. So a crew's tables are never shared:

- A piece is given the tables and not their `Fs`. The reference that could be copied
  is not in its reach, so the compiler refuses such a copy.
- Whoever copies the crew (a snapshot, a copy of the cell, a template) does it by a
  function of the crew. It asks what tables of that size take, counts that for the
  copy, makes them in one hold and lets go. The crew pays nothing and copies nothing.
  Its processes are stopped then (D11), so what was counted is what is copied.
- What the tables refer to (records of files, objects, blocks) is shared, and copied
  before it is changed, as after any copy today: counted, and blocks before the lock.

**A call of several pieces keeps its turn.** On Linux a `read` or `write` at the
offset of a description excludes the others there for the whole call, and so do two
writes to one file. A piece ends after 64 KiB, or because a page has to be brought
in, so without more a parent and its child could cut each other's lines in one log.

The shared half has a list of **turns**: the description, for a call that uses its
offset, the file, for one that changes it (`write`, `pwrite`, an append, a
truncation), and the process and thread. It is empty but for calls under way:

- A call done in one hold looks whether the list is empty, and adds nothing to it.
- One that moved something and is not done enters its turn before it lets go of the
  lock, both parts at once. One that moved nothing yet, as its first page was
  missing, enters none: it looks up the end of the file again. A `readv` or `writev`
  of several buffers enters its turn before the first, and so does `getdents64`,
  until its entries are in the process's memory.
- A call that meets another's turn moves nothing and waits as for the disk, so no
  signal ends it with `EINTR`: on Linux none ends a call on a file. Its process is
  noted among those to wake in the same hold, so no end of a turn is missed. That
  end wakes them, and one that is woken makes its calls that wait for a disk again. Who has a turn never waits for one, so no two wait
  for each other: it waits for a page, a disk or the CPU.
- The turn goes with the call: done, failed, or its process killed (`close_all` drops
  all of a process). It has one exactly while its thread's record says that it moved
  bytes and is to be made again (`Thread::done`), which is looked at after each call,
  signal and answer of a disk. `lseek`, `ftruncate` and an `open` with `O_TRUNC` wait
  for turns and take none. A signal waits for the end of the call, as it does today
  (`bound-long-calls`). A snapshot has no list: the count of bytes moved is in the
  thread's record, and a crew is loaded with the turns those records say.
- What a holder waits for never waits for it. A page that has to be brought in comes
  or does not: with no memory for it the call ends, short or with an error, as in a
  cell today, and its turn with it. It never waits for another process to free some.
- Pipes, sockets, event counters and terminals take no turn, as a call there may wait
  for as long as the other side likes, and waits with no lock and no turn: another
  process goes on at every other descriptor, and at the same one. Two long writes to
  one pipe may mix past `PIPE_BUF`, as on Linux.
- A copy of a running crew makes the turns again from its threads' records, as a load
  does.
- A write holds the lock for a block at a time, as what it adds is counted before
  each, and a read for 64 KiB. The cache of a volume on disk is the volume's: a
  block of it is allocated with the volume's lock held, as today, one in a piece.
- A `readv` or `writev` is one call and one turn. `pread` takes none, and reads do
  not wait for writes at another description, as on Linux's usual file systems.

What stays different: another cell that writes to the same file of a shared volume
knows nothing of the turn, as today: a record of several pieces may be cut by its.

**A process that ends in the middle of a call** leaves the pieces it finished,
as on Linux a `write` cut by a signal does. A cell ends between two pieces, so
the lock is free and each change of a directory is whole or not made. Blocks it
had in hand and never placed go back to the account. Its descriptors close: the
last reference to a description ends it, a removed file's blocks go with it, and
readers of its pipes see end of file.

A cell without `procs` keeps its two halves in place, with no lock. The word in
`Fs` that says today whether its tables are shared (`OWN`) tells them apart, so
the test is one that is there already.

### Memory: one account

A crew has one **account**: an atomic count of frames and a limit, held by
reference from the `Meter` of each process. Sharing one `Meter` is not possible:
it counts in `core::cell::Cell`, for one CPU. Nor would today's count hold: a
write to a shared page is not counted for a cell with a limit
(`CopyFrames`, `kernel/src/cell/fault.rs`), as it replaces a page the cell was
charged for. In a crew parent and child would each keep a page and pay for one:
a process of 50 MiB could fork and hold 100.

The account's rule: **a frame is charged when the crew takes it, copies
included, and credited when the last mapping of it goes.** However many
processes map a frame, it counts once. A lead starts with what it maps and the
host does not own: published pages are the host's, and a template's will be
(`count-inherited-memory` D3, whose kernel part is not in yet; until then a copy
of a template pays for what it maps). So the count is never below what the crew
holds, and the crew never holds more than its limit.

It asks before it takes:

| Step | Account | Set aside (`RESERVE`) |
|---|---|---|
| Take `n` frames | `used + n` if within the limit, else refused | the allocation takes them out of it, under the frames' lock |
| The allocation fails | `used - n` | unchanged |
| Give back a frame others map | unchanged | unchanged |
| Give back the last mapping of `n` | `used - n`, after the next column | `+ n`, in the section of the allocator's lock in which they become free |
| The lead's limit moves, or a child cell is carved from it | the limit changes if `used` fits, in one exchange of both | the difference |
| The lead ends | what is left of the limit stays set aside until its parent has it back, as `Meter::end` does | the parent's step |

A frame is never free without being set aside, not even for a moment: a cell
without a limit on another CPU could take it, and the crew be refused within its
limit. This is the path of `count-inherited-memory` 1.3 (`Metered::free`).
`used` and the limit are two halves of **one 64-bit word**, changed by compare and
exchange. As two atomics, a process could pass its check against the old limit
while a child is carved out. File blocks, pipes and other kernel memory are charged in bytes, whole
frames of them to the account, in that same word: a process that takes a frame and
one that charges bytes never both get the last one. The bytes have a word of their
own, changed after the frames are taken and before they are given back. Beside
another process that charges at the same moment, a call may so be refused up to
the few frames that one counts too early, for as long as it does.

**A 2 MiB page** counts its 512 frames, once. The page table that splits it counts
as one frame when it is made, for each process that splits it. A family of forks counts that table from the start; when a cell becomes a
lead, what was set aside for its tables is the limit's again.

**A limit below what is used** is refused, and nothing changes. The check and the
change are one exchange, so it holds beside processes that take meanwhile. What a
higher limit adds is set aside before the limit moves, and what a lower one gives
up is let go after.

**How the two kinds are told apart.** A process's `Meter` has a cap of 0 and
points to the account.

- *Taking a frame, charging bytes*: past the cap a `Meter` already leaves the hot
  path (`take_expected`), and that cold function asks the account. Other cells
  run what they run today. A cap of 0 says nothing by itself, as a template's
  meter or one that ended has it too: only the pointer tells a crew.
- *Giving back a frame*: `Metered::free` tests today whether the meter has a pot
  (`count-inherited-memory`). The pointer it tests becomes "a pot or an account",
  and the difference is looked at only when there is one.
- *A write to a shared page*: `resolve_write` tests whether the meter has a pot. A
  crew takes the path a family takes, and is looked at apart where that takes the
  copy out of the pot.
- *Giving back bytes*: only where more come back than the meter counts itself,
  which counts none.

The counts of `switch`, `cow_fault`, `fork` and `resume` have to stay level; if
one moves, the test there finds another place before the task is done.

**With `count-inherited-memory`.** Its pot serves cells with a limit each, and
needs to know, for each frame, how many members count it. A crew would be *one*
member, but a frame's one count of references does not say whether two mappings
are of one crew or of two members. Until that is settled, a crew is in no pot,
and nothing a crew took is shared with a cell outside it: the host's copy of a lead
has pages of its own (D11), and so has a child cell that asks for a copy of a
lead (`Source::Fork`). What a lead shares with a template was counted at its
start.

**CPU time** is charged to the account at the end of each slice, and a slice gets
at most what is left. So a crew can pass its limit by at most one slice for each
CPU. **Sockets** count against the lead's limit.

**The meter answers for the account.** Asked for its use, its limit, its bytes or
what is left, the `Meter` of a process gives the account's figures, so every place
that asks is right without knowing of crews. The meter's own limit is 0: it says
that there is a limit, and nothing asked of it fits, which is where the account is
looked for. Cells of no crew pay nothing for it.

**What is added up counts a crew once.** Each process answers the crew's total. No
loop of the kernel adds what meters answer: a parent's room comes from the limits
in the tree, where a process reserves nothing (D1), and the kernel's from
`RESERVE`, which has the account once. `Host::usage`, `usage.rs` and
`count_first` ask one cell. On the host nothing adds the lines of `ps`; it shows
the crew's memory at the lead and none at a process (7.1).

**A look is a hint: only the exchange decides.** Between a look at what is left and
the taking of it, another process may take the last frame. For each place that
looks first:

| Place | The taking after it | If that is refused |
|---|---|---|
| `may_take_page`: a page of a write-or-execute range, the stack (`fault.rs`) | `alloc`, an exchange | Nothing is mapped; tables made on the way stay, counted; the fault ends the process as at its limit |
| `can_map`: `mmap`, `brk`, `mremap` | `alloc` for each page | `ENOMEM`, and what was mapped is unmapped, as today when the kernel's memory runs out. With `MAP_FIXED` what was there is gone, as it can be today |
| `alloc_table`: two frames left before a page nobody counts is split (`cow.rs`) | `alloc` for the table, `alloc_copy` for the part | The table goes back, the entry is as it was, and the write is refused |
| Copies of a group of parts, or of a whole 2 MiB page (`cow.rs`) | `alloc_spare`, `alloc_large` | The group ends there, or the page is copied by its parts |
| `store`, `store_queue`, a new channel, a connection from the host | They count first and look after | Nothing to undo |
| `lent_back`, `sysinfo` | None | |
| `take_copy` (`rhizo-abi`), `take` (`changes.rs`): part of the memory for a copy of the cell's tables is held out of what is left | `charge_own` of all of it, before any is used: the part that does not stay counted too, until the copy is made | The hold is let go of and the call is refused, nothing changed |
| `has_room` before a module's files are mounted (`modules.rs`), and before a change of `/run/rhizo` where no crew is | In a crew, `charge` of the most names it adds, before it adds them; what it did not add goes back | Refused, and nothing changed but tables the cell shared, which it has of its own from then on, as after its own calls. A mount may be refused so between two of its steps: the directories made for it stay, counted, and asking again uses them |
| `hold_own` when a cell leaves its files (`leaving.rs`) | In a crew, `charge_own` until it is let go of (`hold_live`) | It looks again, and asks the kernel for what is no longer left |
| `hold_own` when a cell is suspended (`snapshot.rs`) | None: the hold itself | No other process takes meanwhile: a lead is suspended only without any, and counts for itself by then |
| A KV block shared again (`accel.rs`) | `count_again`, an exchange for each frame | The block is unmapped, as past any limit |
| What the tree gives out of a lead's limit: a lower limit, a child cell, a copy of one, a cell moved under it, a budget for modules (`tree.rs`, `operate.rs`, `admit.rs`) | `narrow`: the account's limit is lowered first, by an exchange | `Budget`, as from the tree, which has not changed. If the tree refuses, the limit is what it was again (`widen`) |
| What a child's program is loaded with (`children.rs`) | `lend`: what is left, up to the child's limit, in one exchange | It is lent less, and loading it fails for want of memory |
| Memory for the tree's own records, part of it out of what is left (`left` in `admit.rs`) | None: a lead's is not relied on | The kernel is asked for all but a byte of it |

**What only a crew's meter is kept from**, each with the task that settles it:

- `CopyFrames` (`fault.rs`) sets the count for cells of no family. A crew always
  has a pot, so it takes the other path: nothing to do.
- `child_of` (`snapshot/copy.rs`) counts the root of a host's copy. A lead's is
  refused until 6.1; the root of a process's own copy is charged there.
- `sync_with` (`tree.rs`) takes the tables of a parked cell out of its count and
  back in. A cell with a limit is not parked when memory is low, and a lead with
  processes never is: its tables could go to another process.
- The end of a cell (`sched.rs`) walks what it maps, as for any limit. The limit goes
  back with the last meter that leads to the account, the lead's (`Meter::end`); a
  process gives none back.
- `counts_first`, `restore_at` and `unmapped` (`live.rs`) ask whether there is a
  limit: yes. Pages not restored yet are of a cell that has no account (below).
- Suspending (`snapshot.rs`) and parking (`park.rs`) end the account of a lead
  alone (`end_crew`): its meter counts what the account did, as before its first
  process, and what is set aside stays. The snapshot, the hold for a suspended cell
  and the resume are then those of any cell, and its part counts once. Resumed, it
  counts for itself until its next process, which makes the account again once its
  pages are restored (6.1). While a process is left, both are refused.
- Copies (`snapshot/copy.rs`): a cell with an account is not forked, by the host or
  by itself, nor made a template, even alone (6.1).
- **The budget for modules** stays in the lead's meter. It is set aside beside the
  limit, no process takes from it, and it goes back with the lead.

The setters that would write past the account have a debug assertion, which is for
tests; in a release build no crew's meter comes to them either:

- `set_used` as a limit is given or taken away (`tree.rs`): a lead has one from
  its start and the tree refuses to take it away.
- `set_used` as a page is copied for a write (`CopyFrames`): of cells of no family,
  and a crew is one.
- `expect` and what goes with it, `adopt` and `unadopt`: of a cell whose pages are
  being restored, or that is parked. `start_crew` refuses such a meter, and neither
  comes to a crew's.
- `set_pages`: as a family starts or a cell is suspended, before the account and
  after it.

At the limit, a call gets `ENOMEM` or `ENOSPC`, and a process that writes to a
shared page ends as a cell at its limit does today; `wait4` reports `SIGKILL`.
Which process that hits is luck, as in a Linux cgroup.

### Sockets

A socket description is shared like any other. The crew has the lead's loopback
network, and every socket in it is the lead's: listening in one process and
connecting from another works as on one machine. Unix socket names are in the
shared tree.

Alternatives:

- **A copy of the tree at each fork.** Rejected: a shell's child writes a file
  its parent then reads.
- **A fixed share of the budget for each process.** Rejected: any share either
  starves `cc1` or leaves the shell without memory.
- **An allowance of frames for each process**, to touch the account less often.
  Rejected for now: a crew would be refused with memory left in other
  processes' allowances. One atomic addition for each frame is small beside
  clearing it.

## D6. What a process holds

**Grants are the crew's.** The holder of a grant is the lead, whichever process
uses it. Where the kernel looks up what the caller holds (`grants.held_by`,
`holds`, `rehome`), it uses the cell's *party*: the lead's number for a process,
its own for any other cell. A cell outside a crew reads one field instead of
another.

- Descriptors passed by `fork` go on working in the child, with the parent's
  grants: a channel, a cell handle, the kernel endpoint, an accelerator session.
- `/run/rhizo` is the crew's directory. A process sees there what it inherited; a
  fork adds nothing. A handle that reaches any process of the crew afterwards is
  the crew's, so it shows there for all.
- A request on the kernel endpoint is the lead's request: a child cell it makes
  is the lead's child, carved from the crew's account.
- The bounds of a cell (256 handles, 128 channels) are the crew's.
- Egress policy, exposure ceiling and module policy are the lead's. The node of a
  process has none of its own, so a change to the lead's holds for all at once.

A message on a channel that two processes read goes to one of them, as with a
socket shared on Linux.

**The console is the lead's.** Descriptors 0 to 2 are inherited like any other.
What a process prints goes to the lead's captured output, in the order written,
within the one bound of a cell's; the host reads it, and gets it with the lead's
end, as any cell's. Input written to the lead goes to whichever process reads
first. A lead has its output itself until it makes its first process, and beside
the crew's records from then on: a cell that is no crew looks for neither.

## D7. Parents, ends and `wait4`

The crew keeps one **process record** for each member: its numbers (D8), parent, group,
session, exit signal, and once ended its status and CPU time. A child needs no
handle for its parent to reach it.

**The bound.** `members = live processes + ended ones not yet reaped` never
passes the lead's descendant limit, nor 1,024 with the lead's other children. An
ended process gives back its memory at once, but its place only when it is
reaped, as on Linux. `fork` is refused with `EAGAIN` when there is no place.

**When a process ends:**

1. Its status and CPU time go into its record.
2. Its children, live and ended, get the lead as their parent.
3. Its parent gets the exit signal, normally `SIGCHLD`, and its threads in
   `wait4` wake. The lead gets one for each ended orphan.

All of it is one step under the records' lock, so no `wait4` sees a child with a
parent that is gone. It walks at most 1,024 records. The signals and wake-ups are
sent after the lock is let go.

**The lead cannot be too full for an orphan.** Every process was counted when it
was made, and a change of parent changes no count. A property test holds this:
after any sequence of forks, ends, orphans and reaps, `members` is within the
limit, every record's parent is a member that is live or the lead, and every
ended process is reported exactly once.

**When the lead ends, the crew ends**, processes that ignore every signal
included. For the tree they are its children with `on_parent_end = cascade`, and
`tree-in-parts` ends them in parts.

**`wait4(pid, status, options, rusage)`**: `pid > 0` a child, `-1` any, `0` and
`< -1` a group; `WNOHANG`; `WUNTRACED`, `WCONTINUED`, `__WALL` and `__WCLONE`
accepted, though no stop is ever reported. Status as Linux encodes it; `rusage`
with the CPU time as user time, the rest zero. `ECHILD` with no matching child.
With none ended the thread waits as for descriptors (`Wait::Io`), so signals and
`SA_RESTART` do what they do there.

With `SIGCHLD` ignored, or `SA_NOCLDWAIT`, an ended child is reaped at once.

## D8. Identifiers

**A crew has numbers of its own**, in the process records (D7) beside each cell's
identifier. They are all a program sees: `getpid`, `getppid`, the results of
`fork` and `wait4`, `kill`, groups and sessions, `si_pid`, the owner `F_GETLK`
tells. (In a copy `getpid` answers another, below.) The number in the domain stays for the tree and the host, and
`rhizo ps --tree` shows both.

A program keeps such numbers (`$!`, a pid file) and expects them to hold while the
process lives. The number in the domain does not: a lead that is moved, or
promoted when its parent ends, takes the cells below it to another domain, where
all get new ones. With the crew's own, no move, promotion or copy of a lead
changes anything inside.

- **The lead is 1**, for itself and its crew only. The others count up from 2, in
  the order they are made.
- **Never used again**, and at most 2^31 - 1, a positive `pid_t`: past it `fork` is
  refused with `EAGAIN`. It does not wrap.
- **A number that names no member is `ESRCH`** (`ECHILD` from `wait4`), also where a
  cell of the domain has it: a crew sees nothing of what other cells there are.
- **A cell without `--procs` keeps the number it has today**, in its domain.
  Nothing changes for it. One with `--procs` is a lead from its start, so its
  number does not change when it first forks.
- A process takes an identifier of the domain too, of which a domain may ask for
  1/16 of those left (`bound-asked-identifiers`): past it, `EAGAIN`.
- Thread identifiers are unique within their cell. A fork's only thread is
  renamed to the child's number, and later ones count up from there, so one may
  equal another process's number. `kill` and `wait4` name processes, `tgkill` a
  thread of a named process, which is how glibc uses them.
- `getppid` is the number of the parent in the process record; 0 for a lead.

**What programs do differently as 1.** Little, and a cell that is a root reads 1
today. On Linux, `bash` 5.2, `dash`, CPython and Node.js ran the same small scripts
(subshells, jobs, orphans, traps, `subprocess`) alike as 1 of a PID namespace and
as any other number. What differs there is the kernel: it drops a signal without a
handler that init gets from its own namespace, so `kill -TERM $$` as 1 does
nothing. Here a lead that gets one ends, and its crew with it (D7): it is no init.
Programs made to be init do look: `systemd` and `busybox init` start as one, `tini`
warns if it is not 1. A program that takes `getppid() == 1` for "my parent ended"
is wrong in a child of the lead, as it is in a container.

**What it costs.** 4 bytes in each record. `getpid` reads the field it reads
today, which holds the answered number, and `wait4` looks at the records anyway. `kill` finds the number among at
most 1,025 records, under their lock, instead of in the tree.

**In a copy, `getpid` answers a new number.** A library that holds the state of a
random generator must notice that it was copied, and OpenSSL 3.0.13 goes by
`getpid` alone. Tried natively with a copy made without the C library's hooks: with
the same number, source and copy drew the same bytes from `RAND_bytes`; with
another, they did not. So each process of a copy has two numbers: the one it is
**known** by, which is its source's and which `$!` and pid files hold, and the one
it **answers**, taken from the crew's own series. In a crew that is no copy they
are one.

- *New in its line.* At the copy, the number was never answered by, nor names, any
  process of the crew it comes from, nor of those that one was copied from: the
  series goes on in the copy from where it was. So a copy of a copy differs from
  both. A crew whose series has not enough left is not copied.
- *Two copies of one template may answer the same number.* That is safe: what a
  library compares is the number it kept, its source's, and each copy differs from
  that. So each draws fresh seeds, from its own `getrandom`.
- *Every way to make a copy counts*: a host fork, a template, a saved file loaded,
  each time it is loaded. A suspend and resume of the same cell is no copy: both
  numbers stay.
- *No confusion.* Both come from one series, so neither is ever another process's.

| Where | What it tells or takes |
|---|---|
| `getpid` | the answered one |
| `kill`, `tgkill`'s process, `setpgid`, `getpgid`, `getsid` | take both, for any process of the crew |
| `gettid`, `tgkill`'s thread, `set_tid_address` | the thread's number, which a copy keeps, as today |
| `getppid`, `fork` and `wait4` in the parent, groups and sessions | the known one |
| `si_pid`, the owner `F_GETLK` tells | the known one, which the others of the crew have |
| `/proc/self` | names no number. There is no `/proc/<pid>`; if there is one, both open it |

So glibc's `raise` and `abort`, which call `tgkill(getpid(), gettid())`, and
`pthread_kill`, which uses the thread's number it kept, work in a copy. A program
that compares `getpid` with a number it kept from before the copy, with `si_pid`,
with `gettid` or with `getpgrp`, sees two, as in a copy today.

CPython's `random` module compares nothing: only its own `os.fork` seeds it again.
A copy made by the host goes on with the same series as its source, as today,
unless its program seeds it again, as the shipped templates do.

It costs 4 more bytes in each record and in format 24.

**No copy of a lead before the test is in.** A host fork, a template and a save of
a lead are refused until the test of 6.1 passes.

**What it changes.** `linux-abi`'s "Copies are told apart" holds for a crew too: a
copy's `getpid` differs from its source's. "Identifiers per domain" does not: task
6.1 brings its change, for crews.

## D9. Signals, groups and sessions

**Any process of a crew may signal any other**, the lead included, and none
outside it by number. They share files, budget and authority, so this gives
nothing new. Without it `(kill $$)` in a subshell would
get `ESRCH`.

| Call | Reaches |
|---|---|
| `kill(pid)`, `tgkill` | the process `pid` of the crew, the caller and the lead included. Else `ESRCH` |
| `kill(0)` | every process of the caller's group, the caller included |
| `kill(-pgid)` | that group of the crew; `ESRCH` if it has no member |
| `kill(-1)` | every process of the crew but the caller and the lead, as Linux leaves out init; `ESRCH` if there is none |

None of them reaches a cell that is no process, not even one below the lead or one
the crew has a handle on: in a crew a number names a process only. `kill(-1)` is
never the lead's group, whose number is 1, as on Linux: its members reach it with
`kill(0)`. In a cell without `--procs`, whose group is itself alone, `kill` stays
as `add-signals` has it. A group signal is one notice for each
member, at most 1,024.

**From outside**, a signal goes to the cell its handle or the host names, not to
the crew. `SIGKILL` to the lead ends the crew, by D7.

`add-signals` says that a cell signals itself, its descendants and what it holds a
handle on, by number. Its specs are not archived yet, so this change adds a
requirement beside them ("Signals within a crew"); whichever is archived second
changes the text of S-D8's two requirements to leave crews out.

- `setpgid(pid, pgid)`: `pid` is the caller or a child of it that has not called
  `execve` (`EACCES` if it has, `ESRCH` for others); `pgid` is 0 or a group of the
  same session (`EPERM`); a session leader does not move (`EPERM`).
- `getpgid`, `getpgrp`, `getsid` for a member, `ESRCH` for anything else.
- `setsid`: `EPERM` for a group leader.
- A lead starts as leader of group 1 and session 1.
- No controlling terminal: `TIOCGPGRP`, `TIOCSPGRP` and `TIOCSCTTY` are `ENOTTY`,
  so `bash` runs without job control, as under a pipe on Linux.
- Ctrl-C in `rhizo attach` (S-D9) goes to the attached cell's group, whose
  members are now those of the record. The protocol has that bit already.

## D10. Isolation

- Outside a crew nothing changes: a process is a cell of its lead's domain, and no
  number outside the crew answers `wait4`, `setpgid`, `getpgid` or `getsid`.
- Inside a crew only memory is kept apart: no process reads or writes another's
  pages. Any other harm one can do to another (files, signals, the budget, a
  handle closed) is allowed by the rule at the top.
- A crew holds no more than its lead's limits. A fork bomb stops at the descendant
  limit with `EAGAIN`, or at the memory limit.
- The files' lock is held for at most 5 ms and never while something is allocated
  (D5). Only the crew's own processes wait for it, and the host when it suspends
  or lists the crew.
- `execve` of a hostile file goes through the checks every program does.

Hostile tests, in `kernel/src/tests/procs.rs`:

- `fork_bomb_in_a_crew`: a lead limited to 8 descendants and 64 MiB forks without
  end from every process: at most 8 processes, `EAGAIN` after that, a cell of
  another domain undisturbed, every frame back when the lead is killed.
- `processes_stay_in_the_crew`: two domains, and a second crew in one of them:
  `kill`, `wait4`, `setpgid`, `getpgid` and `getsid` of every number from 1 to
  1,000, and `kill(-1)`, reach only the caller's crew, not the cells below its lead
  either.
- `a_crew_holds_its_limit`: processes that write pages they share, write files and
  open sockets are refused at the lead's limits, counted against a walk of what
  they map, while a reserved sibling takes all of its own.
- `clone_flags_fuzzed`: 20,000 `clone` and `clone3` calls from a fixed seed, next
  to another cell.
- `exec_hostile_files`: the hostile ELF files of the loader's tests, `#!` loops,
  files past the limits, and a file rewritten during the load: each refused with
  its error or run whole, and after a refusal the calling program goes on.
- `ends_in_the_middle`: processes killed at every piece of a write, a rename, a
  truncate and an `execve`, on 4 CPUs: the others go on, the tree of files is
  sound, every frame comes back.

## D11. Crews under the host

**`rhizo run --procs`** sets the flag. A cell with children needs its memory,
sockets and descendants bounded, so what is not given gets a value:

The values are chosen, not measured.

| Limit | Default | Why |
|---|---|---|
| Memory | half of what the kernel could promise at that moment, at least 32 MiB, else refused | It fits any VM, where a constant would not: in one of 256 MiB (the default) about 100 MiB, room for `gcc`. A second crew still starts |
| Sockets | 128 | Reserved limits may take 2,048 of the 4,096, so 16 crews. A cell gets 256 today, but reserves none of them |
| Descendants | 256 | `make -j` and `configure` run tens of processes at once; a fork bomb stops soon |

An explicit `unlimited` for any of the three is refused with the reason. The
answer to `run` and `rhizo ps` show the values taken. No default for CPU time.

A cell's `spawn` request may set `procs` only with all three limits given, as it
must today.

**`rhizo ps --tree`** shows the processes under their lead, marked, with the parent
of each. The host may kill or signal one process.

**A crew is suspended, resumed, saved, loaded and forked whole**, through its lead.
The same requests for one process are refused with `EBUSY`, and nothing changes:
half a crew is no state its programs could be in.

- *Suspend*: no process runs from the moment the first is captured until all are;
  `tree-in-parts`' mark does that. If one cannot be captured, all go on.
- *`rhizo fork` of a crew with processes*: programs keep pids in their memory
  (`$!`, a pid file), and the copy has the same (D8). It gets a domain of its own,
  which that no longer asks for: task 8.2 looks again whether it must. Cells of two
  domains share no private page, so it is a save
  and a load in the kernel's memory, and costs what they cost. The copy's lead is
  a root, with the host as parent, whoever the original's parent is. Its limits are
  the original lead's, reserved from the host's memory as for any new root, not
  from the original's parent; if they do not fit, the fork is refused. No grant
  comes along: handles become what they are in a file loaded with no grants. A cell
  cannot ask for such a copy. This comes with step 8; until then it is `EBUSY`.
- *`rhizo fork` of a lead without processes*: in its domain as today, but with pages
  of its own (D5).

  **Known limit.** That fork is no longer cheap: a copy of a lead of 50 MiB copies
  50 MiB, where a cell without `--procs` shares them. It is a real loss, as agents
  that run `bash` are the ones people will want to fork. Task 9.1 measures it, time
  and memory, with and without `--procs`, and task 9.8 settles it with
  `count-inherited-memory`. `--procs` cannot become a default before that.
- *Templates, and `spawn` from a cell's own copy*: a lead without processes only,
  else `EBUSY`. Copies share a template's pages, as today: one gives them back at
  no credit it was not charged for (D5).

## D12. Snapshots (format 24) and protocol 21

Format version 24 adds:

- to each cell, the flag `procs` and the mode `reserved` or `crew`;
- to the lead's snapshot, the process records (D7) and the shared half of the
  files (D5), once;
- to each process, its descriptor numbers naming those descriptions, and a
  `vfork` parent's wait with the child's number;
- with the shared files, the ranges members hold with `F_SETLK` (`add-file-locks`,
  which leaves them out of version 22: a cell alone excludes nobody with them):
  file, first and last byte, shared or exclusive, and the member;
- to each cell, a process or not, the inode of its executable, which
  `/proc/self/exe` names, or none. The program may have been removed, or written
  over since it started: the file is then saved as one without a name, with the
  bytes it had, and its blocks are stored once with those of other files that are
  equal;
- to each page record, one bit (4 of its flags): the page is of a private file
  mapping. It is a label, and nothing is allowed, shared or left uncharged by it,
  as whoever wrote the file chose it. A write-or-execute page may have it too
  (`mprotect` on such a mapping).

A pending fork is served before a snapshot, and an `execve` in the middle is made
again (D3, D4), so neither is recorded. The upgrade from version 23 writes no
flag, mode `reserved`, no records, no ranges and no executable: `/proc/self/exe` is then
`ENOENT`, as in a cell loaded from bytes before.

Decoding refuses: a process without its lead in the same bundle, a parent or
group that is no member, more members than the lead's limit, a descriptor of a
description that is not there, a description nobody refers to, two members with
one number, a locked range of no member, of no regular file, past the bounds on
ranges, or over another member's where one of the two is exclusive, a `vfork` wait for a number that is no live child, an executable that is no
regular file of the snapshot.

Control protocol version 21 carries `procs` in `run`, the mark and the parent in
`ps`, and the limits taken in the answer to `run`. The cells' `spawn` frame gets
the flag too.

## D13. The cut

Each line is one small pull request. New files: `crates/rhizo-cell/src/procs.rs`,
`crates/rhizo-abi/src/process.rs`, `kernel/src/cell/procs.rs`,
`kernel/src/tests/procs.rs`.

| Step | What | Waits for |
|---|---|---|
| 1 | `close_range`; `execve` in place for one thread, `#!` included. Useful alone: the entrypoints of images end in `exec` | this design |
| 2 | The process records as plain data | this design; beside 1 |
| 3 | The account in `quota.rs` | the queues' memory change and the open fix, both in `Meter` |
| 4 | `rhizo-cap`: `procs`, mode `crew`, the party of a cell | the kernel part of `tree-in-parts`, which changes the same byte of `Node` |
| 5 | `rhizo-fs`: `Tables` in two halves with no change in behaviour; then the shared half behind its lock | `bound-file-copies` in `Tables` |
| 6 | Kernel: `fork`; ends and `wait4`; `vfork` and `execve` with threads; groups; hostile tests | 1 to 5 |
| 7 | The host: `--procs`, `ps`, protocol 21 | 6 |
| 8 | Snapshots: format 24, whole crews | 7, `tree-in-parts`' marks |
| 9 | Benchmarks, documents, workloads | 6 and 7 |

Hotspots: `host.rs` and `sched.rs` do not change. `snapshot.rs` changes in step 8
only. `slice.rs` gets one arm in step 1 (D4), after `charge-slices-whole`, which is
open there.

## D14. Performance

- A cell without `procs` has no lock, account or record to look at. The places
  where the two are told apart are listed in D5 and D6. Every gated count stays
  level: `switch`, `cow_fault`, `fork`, `resume`, and the file metrics for step 5.
- New metrics of the `bench-cell` kernel:
  - `proc.fork_us`: a process of 50 MiB forks, the child ends, `wait4` returns.
  - `proc.spawn_us`: `posix_spawn` of a static program that ends at once, to
    `wait4`.
  - `rhizo fork` of a lead of 50 MiB, time and memory, beside the same cell without
    `--procs` (D11).
  - `proc.shell_us`: `bash -c 'true | true'` from a warm shell, where `bash` is
    packed.
- `execve` alone, before there is a `fork`, is timed by `proc.exec_us`: a static
  program that starts itself again in its own place, 10 times over, per time.

## D15. Workloads checked against Linux

Packed as the distribution programs are (spec `workloads`, distribution
programs in cells: the host's binaries with their interpreter and
libraries, where the cells' architecture is the host's), each run in a
cell with `procs`, and the same command natively from the top of the
packed tree (the differential check):

- `bash`: a script with pipelines, redirections, `$(...)`, subshells,
  `&` and `wait`, a `trap` on `INT` sent with `kill`, exit statuses.
- `git`: `init`, `add`, `commit`, `log --oneline`, `status`, a
  `pre-commit` hook script.
- CPython: `subprocess.run` with `capture_output`, `Popen` with pipes
  and `communicate`, a `timeout` that kills the child, `start_new_session`.
- `gcc`: compiles and links a C program (`cc1`, `as`, `collect2`, `ld`)
  and runs it.

## Decided by the coordinator

1. **A crew is one party** (top): any process may signal any other, `kill(0)`,
   `kill(-pgid)` and `kill(-1)` included, never outside it.
2. **Descriptors passed by `fork` carry the parent's grants** (D6). The first
   version closed them.
3. **One atomic account** for each crew, and cells outside pay nothing for it (D5).
4. **`Tables` split, one lock** (D5): nothing taken from what a limit set aside
   while it is held, at most 5 ms.
5. **No sharing of private programs now** (D4); measured with the workloads.
6. **`fork` waits in a kind of its own** (D3), and **`execve` runs in steps in the
   caller's time** (D4).
7. **No handle for each child, no hook in `host.rs`, no argument for `copies`**
   (D3, D7).
8. **Flat in the tree**, if it can be: it can (D1).
9. **`--procs` sets the three bounds** if they are not given, and refuses only an
   explicit `unlimited` (D11).
10. **Only a whole crew** is saved, forked or suspended (D11).
11. **Numbers**: snapshot format 24 (23 is `add-images`'), control protocol 21
    (18 until other changes took the versions up to 19).
12. From the first version: **`vfork` is a copy** (D2), with the exit status 127 of
    a failed `posix_spawn` as a recorded limitation; **`SIGCHLD`** only for
    processes; Ctrl-C goes to the attached cell's group.
13. **Format 24 names each cell's executable** (D12), for `/proc/self/exe` after a
    load.
14. **A crew has numbers of its own** (D8): the lead is 1, none is used again, and
    `kill` reaches the crew's processes only (D9). In a copy `getpid` alone answers
    a new number, so that random generators notice (D8).

## Open questions

- **Should an append hold off other appends to the same file until it ends?** A
  `write` of more than 64 KiB can give up its CPU between two pieces, and only the
  threads of its own cell wait for its end (`bound-long-calls` D4). Two
  processes are two cells, so long records that they append to one log could mix,
  where Linux keeps each `write` whole. To be answered before the processes of a
  crew share files (D5).
