# Design

This change builds on `add-signals` (cited as `S-Dn`) and on the cell
hierarchy (`add-cell-hierarchy`, cited as `H-Dn`). The coordinator
decided:

1. Processes are reinterpreted natively as child cells, not copied from
   Linux's process table.
2. Snapshot format version 22 is this change's; no other number is used.
3. The control protocol gets no new version: additions are optional
   trailing fields of version 6, which a version-5 frame cannot carry
   (`encode_as(5)` returns `Error::Version` when one is set).
4. New files hold the work: `kernel/src/cell/procs.rs`,
   `crates/rhizo-abi/src/process.rs` and `crates/rhizo-cell/src/procs.rs`;
   the hotspots `kernel/src/cell/{live,sched,host}.rs` take one-line
   hooks only, named in D13.
5. No benchmarked path regresses; a cell that never forks pays nothing.
6. A process never crosses a domain, and never holds more than its
   family root was given.
7. Minimal code: only what `bash`, `git`, CPython's `subprocess` and
   `gcc` need.

## D1. A process is a child cell

Rhizo already has every piece a process needs: a copy-on-write fork of
a whole cell that shares page tables (`rhizo-mm` `cow`, spec `fork`),
children made inside a domain with numbers there (spec `linux-abi`,
identifiers per domain), budgets carved from a parent, handles to
observe and control a child, and programs started from a cell's files
(`rhizo-abi` `exec`). A Linux process tree adds nothing to that but
names. So:

- **A process child** is a child cell in the parent's domain, made by
  `fork`, `vfork`, `clone` or `clone3` (D2). Its pid is its number in
  the domain; `getppid` is its parent's (D8).
- **`execve`** replaces the program of a cell in place (D4). After a
  fork, the cell is the child, so `fork` + `execve` (or glibc's
  `posix_spawn`) starts a child cell from the parent's files, as the
  kernel endpoint's `spawn` with `Source::Program` does, keeping the
  number the parent already holds.
- **The family** (D5) is a cell that is not itself a process child (the
  **family root**) and all its process descendants. What processes
  share on Linux (one file system, one network namespace, inherited
  open files and pipes, one cgroup) they share within their family and
  nowhere else.
- **Who may**: a node flag, `procs`, in `rhizo-cap`'s tree. The host
  sets it (`rhizo run --procs`), a cell's `spawn` request may set it for
  a child only if the requester has it, and process children inherit
  it. Without it every process call returns `ENOSYS` exactly as today
  (spec `threads`, refused clones), so no existing cell changes. It is
  not a right of the kernel endpoint, because process children hold no
  endpoint (D6) and must still fork (`bash` runs `git`, which runs
  `git-upload-pack`).

Alternatives:

- **A process table inside a cell** (several address spaces under one
  cell, as Linux tasks under one cgroup). Rejected: a second kind of
  isolated unit beside cells, with its own scheduling, accounting and
  snapshot story; everything Rhizo proves about cells (isolation,
  quotas, suspend, copy) would have to be proved again.
- **Processes only through the kernel endpoint's `spawn`**. Rejected:
  unmodified programs call `fork` and `execve`, not Rhizo's endpoint;
  that is the gap this change closes.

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
- Past the family's descendant limit: `EAGAIN` (Linux's
  `RLIMIT_NPROC`; `bash` retries, then reports); past its memory:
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

A process clone is served by the host, as the endpoint's `spawn` is
(`kernel/src/cell/children.rs`), because it needs the tree and the cell
off its CPUs:

1. `rhizo-abi` (`process.rs`) checks the flags and the `procs` flag,
   records the request in the calling thread's process record (flags,
   stack, TLS, the `tid` pointers), puts the thread to wait
   (`Wait::Sleep(u64::MAX)`, the record says why) and returns
   `Outcome::Block`. The kernel queues `{cell, tid}` and sets `ASKED`
   (`procs.rs`'s atomic), waking CPU 0.
2. `Host::collect` (hook H2) calls `serve_procs`, which takes the cell
   (`take_cell`), makes one copy with `Host::copies(id, 1, false)` (the
   native fork, `kernel/src/cell/snapshot.rs`), and then in the copy:
   keeps only the calling thread, renamed to the child's number (Linux:
   a fork's only thread has `tid == pid`, and glibc writes it through
   `CLONE_CHILD_SETTID`), with its result register 0, the given stack
   and TLS, and `clear_tid` from `CLONE_CHILD_CLEARTID`; drops queued
   signals and the timer (Linux does not inherit them); closes the
   handle-backed descriptors (D6). It enters the copy as a child of the
   parent in the tree, in budget mode `family` (D5), with the `procs`
   flag, the parent's egress and ceiling, `on_parent_end` set to the
   family rule (D7), and gives the parent an unlabelled handle on it
   with `observe`, `control` and `signal` (D7).
3. The parent's thread gets the child's number (and
   `CLONE_PARENT_SETTID` written), or the error; it is filed again. For
   `CLONE_VFORK` it keeps waiting until the child's `execve` or end
   (D4, D7).

A cell is never captured with a process request pending: a suspend,
copy or save of it serves the request first (they take the cell the
same way).

Alternatives:

- **Copy on the cell's own CPU inside the call**. Rejected: the copy
  enters the tree, the grant table and the scheduler, all the host's;
  doing it in the call would take those locks on every CPU. The round
  trip through the host is what `cell.child_spawn_us` already measures
  for `spawn`, and `proc.fork_us` will.

## D4. `execve`: a new program in the same cell

`execve(path, argv, envp)` (and `execveat` with `AT_FDCWD` or an empty
path and `AT_EMPTY_PATH`) is also served by the host (hook H2), after
the call copied its strings into the thread's process record (bounded:
`ARG_MAX` of 2 MiB, else `E2BIG`):

- The program comes from the cell's files, which for a process are the
  family volume (D5). `#!` lines are read as Linux reads them (the
  interpreter and at most one argument, one level; deeper is
  `ENOEXEC`). ELF files go through `rhizo_abi::exec` with their
  interpreter, as `spawn` with `Source::Program` does.
- The new address space is built first; on failure the call returns
  the error (`ENOENT`, `EACCES`, `ENOEXEC`, `ENOMEM`, `E2BIG`) and the
  old program goes on. On success the old space is released as at a
  cell's end (`user::release_user`, `space::destroy`), and the cell
  keeps its number, parent, family, `procs` flag, budget, group and
  session, descriptors other than close-on-exec ones, mask, pending
  signals, ignored dispositions and timer; handlers go back to default,
  the alternate stack and the AArch64 return page mapping go
  (`add-signals`), other threads end, `MADV_WIPEONFORK` ranges go.
- A `vfork` parent waiting on this cell is released (D2).
- `execve` in a cell without `procs` is `ENOSYS`, as today.

Alternatives:

- **`execve` as a new child cell**, the old one ending. Rejected: the
  pid would change, or the new cell would have to take over the old
  one's number, handles, descriptors and place in the tree, which is
  what replacing the program in place already is.

## D5. The family shares what Linux processes share

**Files.** At a family root's first process clone, its tree (all of `/`
except `/run/rhizo`, which the kernel keeps per cell) moves into a live
volume (`Tables::share`, `kernel/src/cell/views.rs`), mounted at `/`;
each process child mounts the same volume read-write. `bash`'s
redirections, `git`'s objects and `gcc`'s temporary files are then seen
at once by every process, as on one machine. Two limits of live views
change for a family volume only:

- Files in it can be mapped (private mappings: the mapping takes the
  file's blocks as they are at the `mmap`, copy-on-write) and started
  (`execve`, interpreters, `dlopen`). Live views refuse that (`ENODEV`)
  because their volume may be shared with another domain; a family
  volume is in one domain, so its pages go through the domain's page
  cache as the cell's own files did (spec `cells`, file pages shared
  between cells).
- Unix socket names can be made in it (CPython's `multiprocessing`,
  local servers): they name sockets of the family's one network.

A cell that never forks keeps its own tree, and its file calls take no
volume lock: nothing changes for it.

**Open file descriptions.** On Linux a fork shares each open file
description (offset, status flags) with the child: `{ echo a;
/bin/echo b; echo c; } > out` relies on it. At a fork, each description
the parent passes on moves into the family volume as a shared
description (offset and flags behind the volume's lock), and both
cells' descriptors refer to it; it ends when the last one closes.
Descriptions a cell opens later stay its own until a fork passes them
on. The change is in `rhizo-fs` (`ViewFd` gains a shared offset).

**Pipes.** A pipe a fork passes on becomes a **family pipe**: its
buffer moves from the cell's `rhizo-fs` into `rhizo-net`, beside Unix
streams, which already wake waiting cells across CPUs. Readers and
writers in any process of the family see one buffer; end of file comes
when the last writer closes, `EPIPE` and `SIGPIPE` when the last reader
did. A pipe used inside one cell stays in its `rhizo-fs`, untouched.

**Sockets.** A socket descriptor a fork passes on refers to the same
`rhizo-net` socket in both cells (reference counted), and the family
shares one loopback network: a process child joins its family root's
network instead of getting its own. Listening in one process and
connecting from another works as on one machine.

**Not shared**: `epoll` instances and event counters are copied, as a
native fork copies them; descriptors of handles are closed (D6).

**Budget.** The budget record's mode field (spec `cell-hierarchy`,
reserved children only) gets its second value, `family`. A process
child's node is in mode `family`: it reserves nothing; its memory,
sockets and CPU time count against its family root's reserved limits,
through one shared meter (`kernel/src/cell/frames.rs`'s `Meter`, shared
by reference), and each process counts as one of the root's
descendants. So the family as a whole never exceeds what its root got,
which was reserved from the root's own parent: domains and other
families see nothing of it. Within the family, processes compete as
Linux processes in one cgroup do; that is the behaviour programs
expect of `fork`.

Alternatives:

- **Copy the tree at each fork** (the native fork's private files).
  Rejected: a shell's child writes a file its parent then reads.
- **Carve a fixed share for each process child** (reserved mode).
  Rejected: nothing in `fork` says how much a child needs; any fixed
  share either starves `cc1` or leaves the shell without memory, and
  pipelines would split the budget arbitrarily.
- **Share pipes by moving every pipe into `rhizo-net`**. Rejected: it
  would slow the pipes of every cell for the few that fork.

## D6. What a process child holds

A process child inherits its parent's descriptors (D5) and **no
handle**. Before it runs, the kernel closes in it every descriptor of a
`/run/rhizo` entry (channel endpoints, cell handles, accelerator
sessions, the kernel endpoint, views' grants), and its `/run/rhizo`
holds only `inbox` and `generation` (spec `cell-hierarchy`, no ambient
authority). Authority moves only explicitly: `SCM_RIGHTS` over a
channel, or a grant. The descriptors of the parent's views stay: views
are mounts in the family volume's tree, seen by every process of the
family, and they are the parent's, charged to it.

Its egress policy and ceiling are its parent's, so a process can never
reach more of the network than the cell that made it, and the exposure
check holds unchanged.

## D7. Ends, `wait4`, `SIGCHLD` and orphans

- **The parent's handle.** Each process child is reached through an
  unlabelled cell handle its parent holds (`observe`, `control`,
  `signal`; no `/run/rhizo/cell/` entry), counted against the parent's
  256 handles. `kill(pid)` and `wait4(pid)` find it by the child's
  number.
- **The end.** When a process child ends, `Host::cell_left` (hook H3)
  calls `procs::ended`, which turns the handle's last word into an
  **ended record** in the parent's process record (number, status,
  CPU time; about 32 bytes, charged to the parent, at most one per
  child), drops the handle, wakes a thread of the parent waiting in
  `wait4`, and raises the child's exit signal (normally `SIGCHLD`) on
  the parent through `add-signals`' posting.
- **`wait4(pid, status, options, rusage)`**: `pid > 0` a child, `-1` any
  child, `0` and `< -1` a group (D9); `WNOHANG`; `WUNTRACED`,
  `WCONTINUED`, `__WALL` and `__WCLONE` accepted (no stops are ever
  reported); status as Linux encodes it (`code << 8`, or the signal);
  `rusage` with user time from the child's CPU time, the rest zero.
  With no child matching: `ECHILD`. With none ended: the thread waits
  as for descriptors (`Wait::Io`), so the call is made again when it is
  woken, and `SA_RESTART` applies (S-D6).
- **Automatic reaping**: with `SIGCHLD` ignored or `SA_NOCLDWAIT`, no
  ended record is kept, as on Linux.
- **Orphans.** When a process other than the family root ends, hook H3
  runs before the tree applies its end, and moves its live process
  children to its family root (`rhizo-cap` re-parenting inside the domain; the
  budget does not move, since all of it is the family's), whose
  `wait4` reaps them, as a Linux subreaper does. Their `getppid` then
  returns the family root's number. `bash -c 'sleep 10 &'` leaves
  `sleep` running.
- **The family root's end** ends its family: process children are made
  with `on_parent_end = cascade`, and nothing moves them away from the
  root first. It is the end of a PID namespace's init.
- An ended child's record goes when the parent reaps it or ends; the
  records are bounded by the children a cell can have (1024).

## D8. Identifiers

- A process's pid is its cell's number in the domain, as for every cell
  (spec `linux-abi`, identifiers per domain); a fork's copy differs from
  its source (spec `linux-abi`, copies are told apart) by construction.
- Thread identifiers stay unique **within their cell** (spec
  `threads`): a fork's only thread is renamed to the child's number,
  later threads count up from there. A thread identifier may equal
  another cell's number; `kill` and `wait4` always name cells, `tgkill`
  names a thread of a named cell and `tkill` a thread of the caller,
  which is how glibc uses them (`raise` and `pthread_kill` use
  `tgkill(getpid(), tid)`). Making thread identifiers unique in the
  domain would put the tree's counter on the path of every thread
  creation, for no program the target set runs.
- `getppid`: the parent's number when the parent is in the same domain
  (always, for a process), 0 for a root, as today.

## D9. Process groups and sessions

Each process record holds `pgid` and `sid`, both numbers of the family.
A family root starts with both equal to its own number.

- `setpgid(pid, pgid)`: `pid` is the caller or one of its process
  children (`ESRCH` otherwise); `pgid` is 0 (its own number) or an
  existing group of the same session in the family (`EPERM`
  otherwise); a session leader cannot move (`EPERM`).
- `getpgid`, `getpgrp`, `getsid` of a family member; `ESRCH` for
  anything else.
- `setsid`: a new session and group numbered as the caller; `EPERM`
  for a group leader.
- `kill(0, sig)`, `kill(-pgid, sig)`: every cell of that group in the
  caller's family that the caller may signal (S-D1: itself, its
  descendants, grants); `ESRCH` if none. `wait4(0)`, `wait4(-pgid)`:
  the caller's children in that group.
- No controlling terminal: `TIOCGPGRP`, `TIOCSPGRP` and `TIOCSCTTY` are
  `ENOTTY`, as on a descriptor that is not a terminal. `bash` started
  without a terminal runs without job control, as it does under a pipe
  on Linux.
- Ctrl-C from `rhizo attach` (S-D9, decided by the coordinator; Ctrl-]
  detaches) goes to the attached cell's process group, which this
  change gives members: the live cells of its subtree whose `pgid` is the attached
  cell's. A process that called `setsid` or moved to another group is
  not interrupted, as a background job is not on a terminal. The
  protocol does not change.

## D10. Isolation

- A process is a cell of its parent's domain; nothing in this change
  makes a cell in another domain or names one. `kill`, `wait4`,
  `setpgid`, `getpgid` and `getsid` resolve numbers in the caller's
  family (and `kill` also its grants, S-D1); a number outside is
  `ESRCH` or `ECHILD`, whether or not a cell has it.
- A family holds no more than its root's reserved limits (D5), and a
  fork bomb stops at the root's descendant limit with `EAGAIN`.
- No handle is inherited (D6); egress is the parent's (D6).
- The family volume is in one domain, and its pages are kept per domain
  (spec `isolation`, file pages kept per domain).
- `execve` of a hostile file in the volume is refused as any cell's
  program is (`ENOEXEC`), through the same ELF checks.

Hostile tests (in `kernel/src/tests/procs.rs`):

- `fork_bomb_in_a_family`: a family root limited to 8 descendants and
  64 MiB forks without end from every process: at most 8 processes,
  the rest `EAGAIN`, another domain's cell runs undisturbed, and every
  frame comes back when the root is killed.
- `processes_stay_in_the_family`: two domains, and a second family in
  the same domain; `kill`, `wait4`, `setpgid`, `getpgid` and `getsid`
  of every number from 1 to 1000 reach only the caller's family
  (`ESRCH`, `ECHILD` and `EPERM` otherwise), and nothing in another
  family or domain changes.
- `fork_inherits_no_handle`: a cell holding a channel, a cell handle, a
  view grant, an accelerator handle and its kernel endpoint forks; the
  child's descriptors of them are closed and its `/run/rhizo` holds only
  `inbox` and `generation`.
- `clone_flags_fuzzed`: 20 000 `clone` and `clone3` calls with flags,
  stacks and argument blocks from a fixed-seed generator, next to
  another cell: each returns a number or an errno, at most the
  descendant limit of cells exist at once, both cells finish, every
  frame comes back.
- `exec_hostile_files`: `execve` of the hostile ELF files of the
  existing loader tests, of `#!` loops and of files past the limits:
  each refused with its error, and the calling program goes on.
- `family_budget_holds`: a family whose processes together write files,
  map memory and open sockets is refused at its root's limits, while a
  reserved sibling family can still take all of its own.

## D11. Families under the host

- `rhizo run --procs` sets the flag: the `run` request gets an
  optional trailing byte in version 6 (`encode_as(5)` with it set
  returns `Error::Version`). A cell's `spawn` request on its kernel
  endpoint gets the same trailing byte (the cell protocol's frames),
  refused with `EACCES` when the requester lacks `procs`.
- `rhizo ps --tree` shows process children under their parent, marked
  as processes.
- **Suspend, resume, save, load**: a family is handled through its
  root as a subtree (spec `control-plane`, saving a subtree; `rhizo
  save --tree`): each process gets its snapshot, and the family's
  volume, shared descriptions and pipes are recorded once (D12). The
  same requests on a process that is not a family root are refused
  with `EBUSY`, since half a family is not a state any process tree
  can be in.
- **Copies**: `rhizo fork`, `rhizo template` and a cell's
  `spawn` with `Source::Fork` or a template of a cell that has live
  process children are refused with `EBUSY`; with none (a shell at its
  prompt), they work as today, the family volume copied as a snapshot
  view would be. A copy of a whole family is out of scope.
- Killing a family root kills its family (D7).

## D12. Snapshots (format version 22)

Version 22 adds to each cell's tree section the `procs` flag and the
budget mode `family`, and a process section after the handles section:

- the process record: `pgid`, `sid`, the exit signal, the ended
  records, a pending `vfork` wait (the child's number);
- for each descriptor, whether it refers to a shared description or a
  family pipe, by its number in the family;
- in the family root's snapshot only, the shared descriptions (offset,
  flags, the file they name in the volume) and the family pipes (buffer,
  ends), with the volume itself recorded as a live mount owned by the
  root (version 13's views).

A pending fork or exec is never recorded (D3). The step from the version before it (21) writes
an empty process section and mode `reserved`. Decoding refuses records
whose numbers are not in the bundle, pipes past `PIPE_CAP`, and a
`family` mode on a cell without a family root above it in the same
bundle.

Version 22 is reserved by the coordinator (decided by the coordinator:
18 `add-cpu-profile`, 19 `add-signals`, 20 `incremental-suspend`'s
difference files, 21 budgets, 22 this change, 23 volumes). The upgrade
is one step from the version before it (21). The coordinator may
renumber at merge time if another reserved version lands first; the
step then follows the new number.

## D13. Where the change touches shared code

New files: `crates/rhizo-cell/src/procs.rs` (the process record),
`crates/rhizo-abi/src/process.rs` (the calls),
`kernel/src/cell/procs.rs` (serving requests, the family, exec, ends,
reaping), `kernel/src/tests/procs.rs` (in-kernel tests).

Hotspots:

- **H2, `kernel/src/cell/host.rs`, `Host::collect`**, after H1 of
  `add-signals`:
  `if procs::ASKED.load(Ordering::Relaxed) { self.serve_procs(); }`
- `kernel/src/cell/live.rs`: none. The family's meter is `Live::frames`
  (its type, `Meter`, becomes shareable in `frames.rs`), its volume is
  in `Live::fs`, its network in `sockets.rs`.
- `kernel/src/cell/sched.rs`: none. Waiting parents use the existing
  waits (D3, D7), and the host files them again with `with_live`.

Other shared files (not hotspots):

- **H3, `kernel/src/cell/handles.rs`, `Host::cell_left`**, first line:
  `if procs::ANY.load(Ordering::Relaxed) { self.proc_left(id, ending); }`
- `crates/rhizo-abi/src/threads.rs`, `clone`: the `-ENOSYS` line for a
  process becomes `return process::clone(cell, cx, args);`.
- `crates/rhizo-abi/src/lib.rs`: dispatch lines for `fork`, `vfork`,
  `execve`, `execveat`, `wait4`, `setpgid`, `getpgid`, `getpgrp`,
  `setsid`, `getsid`, `close_range`; `Getppid` reads the record.
- `crates/rhizo-cell/src/lib.rs`: `Cell::proc: Option<Box<Proc>>`.
- `kernel/src/cell/snapshot.rs`: `copies` keeps one thread when asked
  (one argument).
- `kernel/src/cell/children.rs`: `enter_child` takes the budget mode.
- `kernel/src/cell/views.rs`: the family volume made at the first fork.
- `kernel/src/cell/frames.rs`: `Meter` shared by reference.
- `kernel/src/cell/sockets.rs`: a family's one network.
- `crates/rhizo-cap`: the `procs` flag, mode `family`, orphans to the
  family root.
- `crates/rhizo-fs`: shared descriptions; family volumes mappable and
  startable.
- `crates/rhizo-net`: family pipes.
- `crates/rhizo-snapshot`: version 22.
- `crates/rhizo-control`: the trailing bytes of `run` and `spawn`.

## D14. Performance

- A cell without `procs`, or that never forks, runs exactly the code it
  runs today: no volume lock, pipes in its own files, its own meter.
  Every existing metric and instruction count stays within its
  threshold; `cell.fork_us`, `cell.spawn_us` and the file metrics are
  the ones to watch.
- New metrics, robust cell figures of the `bench-cell` kernel:
  - `proc.fork_us`: a process of 50 MiB forks, the child `_exit`s, the
    parent's `wait4` returns; per fork.
  - `proc.spawn_us`: `posix_spawn` of a static program that exits at
    once, to `wait4`; per spawn.
  - `proc.shell_us`: `bash -c 'true | true'` from a warm shell process,
    to `wait4` (where `bash` is packed: the cells' architecture is the
    host's).
- Families' file calls go through the volume's lock; `cell.view_read_us`
  already measures that path.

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

1. **The family budget** (D5) is accepted as designed: the family is
   carved from its root's parent, and its processes share it (budget
   mode `family`).
2. **`vfork` as a copy** (D2) is accepted. The exit status 127 on an
   `execve` failure under glibc's `posix_spawn` is a recorded
   limitation; CPython's `subprocess` reports exec errors through its
   own error pipe (`_posixsubprocess`) and is unaffected. The exact
   alternative (the child as a thread of its parent until `execve`)
   stays recorded in D2.
3. **Snapshot versions** (D12): 22 is this change's, one step from the
   version before it; the coordinator may renumber at merge time.
4. **Ctrl-C in `rhizo attach`** goes to the attached cell's process
   group; Ctrl-] detaches (`add-signals` D9).
5. **`SIGCHLD`** only for process children (D7).
6. **Order**: this change waits for phases 1 and 2 of `add-signals`;
   hook H1 lands before H2 (D13), in separate pull requests.
