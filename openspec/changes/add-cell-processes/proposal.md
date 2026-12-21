# Proposal

## Why

A cell has no processes. `clone` without `CLONE_VM` returns `ENOSYS`
(`crates/rhizo-abi/src/threads.rs`; design D5 of `add-threads`, which
`add-agent-workload` relied on), and there is no `execve`, `wait4` or
`vfork`. So the tools an agent uses every day cannot run inside it:
`bash` runs every command in a child, `git` runs `git-*` helpers, hooks
and pagers, CPython's `subprocess` forks or spawns, and `gcc` is a
driver that starts `cc1`, `as` and `ld`. Today an agent that needs a
command must call it through an `exec` module linked with `rhizo-mod`
(design D1 of `add-cell-modules`), which cannot run an arbitrary binary.

Rhizo does not add a process table beside its cells. It reinterprets
processes natively: **a process is a child cell.** `fork` is the native
copy-on-write copy of a cell, made inside its domain as its child;
`execve` starts a program from the family's files in that cell; `wait4`
waits for a child's end through the handle its parent holds; the pid is
the cell's number in its domain. Everything a process may use is carved
from, or shared within, what its family root was given.

## What Changes

- **Process children.** A cell whose node allows processes (a new
  `procs` flag, set by its creator and inherited) can `fork`, `vfork`,
  `clone` without `CLONE_VM` and `clone3` with the supported flags
  (design D2). Each call makes a child cell in the same domain: a
  copy-on-write copy with only the calling thread, whose identifier is
  the child's number. A cell without the flag gets `ENOSYS`, as today.
- **`execve`** replaces the program of the calling cell, keeping its
  number, parent, descriptors (not close-on-exec ones), mask, pending
  signals and timer; `#!` scripts with one interpreter line.
  `posix_spawn` is glibc's `vfork` and `execve`, so it works unchanged.
- **The family.** A cell and its process descendants form a family
  that shares, as a Linux process tree shares a machine:
  - one file tree (all of `/` but `/run/rhizo`), a live volume made at
    the first fork; files in it can be mapped and started;
  - one loopback network;
  - the open file descriptions and pipes a fork passes on (shared
    offsets, end of file when the last writer closes);
  - one budget: process children draw from the family root's reserved
    limits (budget mode `family`, the second mode the budget record was
    made for), so a family never holds more than its root got.
- **No authority by inheritance**: a process child inherits its parent's
  descriptors but no handle: `/run/rhizo` entries, channel endpoints,
  accelerator sessions and the kernel endpoint are closed in the child.
- **`wait4`** for a child, any child or a group (`WNOHANG`, the status
  of an exit or a signal, CPU time in `rusage`); `SIGCHLD` with the
  child's exit signal (`add-signals`); `SA_NOCLDWAIT` and an ignored
  `SIGCHLD` reap automatically. Orphans go to the family root, which
  reaps them; when the family root ends, the family ends, as a PID
  namespace does when its init ends.
- **Process groups and sessions** inside a family: `setpgid`,
  `getpgid`, `getpgrp`, `setsid`, `getsid`, `kill` and `wait4` of a
  group. No controlling terminal and no job-control stops.
- **`getppid`** returns the parent's number (0 for a family root).
  `close_range` (CPython's `subprocess` closes descriptors with it).
- **Host**: `rhizo run --procs` (an optional trailing field of `run` in
  protocol version 6), process children in `rhizo ps --tree`, Ctrl-C of
  `rhizo attach` sent to the attached cell's process group. A family is
  suspended, resumed, saved and loaded through its root, as a subtree;
  the same operations on a process that is not a family root are
  refused with `EBUSY`.
- **Snapshots**: format version 22 holds each cell's process record and
  the family's shared descriptions and pipes.
- **Tests**: library tests on the host, in-kernel tests on both
  architectures, hostile tests (fork bombs, flags, families that try to
  reach outside), and workloads checked against Linux: `bash`, `git`,
  CPython's `subprocess`, `gcc`.
- **Benchmarks**: `proc.fork_us`, `proc.spawn_us`, `proc.shell_us`; no
  existing metric may get worse.

### Out of scope

- Threads sharing memory between cells: `clone` with `CLONE_VM` and
  without `CLONE_VFORK` or `CLONE_THREAD` (`ENOSYS`).
- Namespaces (`CLONE_NEW*`), `CLONE_PARENT`, `CLONE_PIDFD`,
  `pidfd_open`, `waitid`, `ptrace`, `PR_SET_CHILD_SUBREAPER` and
  `PR_SET_PDEATHSIG` (the family root is always the subreaper).
- Terminals: controlling terminals, `tcsetpgrp`, job-control stops and
  continues (`add-signals` ignores them).
- Sharing `epoll` instances and event counters across a fork: the child
  gets copies.
- Native copies of a whole family (`rhizo fork` and templates of a cell
  with live process children are refused with `EBUSY`).

### Dependencies

`add-signals` (delivery, `SIGCHLD`, `SIGKILL` for `timeout`,
`Ending::Signal`), the cell hierarchy and views of `add-cell-hierarchy`,
and snapshot format version 21 before 22 (each upgrade is one step
from the version before it; the coordinator may renumber at merge
time).

## Capabilities

### New Capabilities

None: processes extend `linux-abi`, `cells` and `cell-hierarchy`.

### Modified Capabilities

- `linux-abi`: process calls, `execve`, `wait4`, groups, `getppid`.
- `threads`: which clones make processes.
- `cells`: processes as child cells, families.
- `files`: the family's file tree.
- `cell-hierarchy`: the `family` budget mode, what a process child holds.
- `snapshots`: process records (format version 22).
- `isolation`: families stay in their domain and budget.
- `control-plane`: `run --procs`, families under the host.
- `workloads`: `bash`, `git`, `subprocess`, `gcc`.
- `benchmarks`: process metrics.

## Impact

- `crates/rhizo-cell/src/procs.rs` (new): the process record as plain
  data; one field in `Cell`.
- `crates/rhizo-abi/src/process.rs` (new): `fork`, `vfork`, `clone`,
  `clone3` of processes, `execve`, `wait4`, groups, `close_range`;
  `threads.rs` hands process clones to it.
- `crates/rhizo-cap`: the `procs` flag and the `family` budget mode in
  the tree, re-parenting of orphans to the family root.
- `crates/rhizo-fs`: shared descriptions, files of a family volume
  mapped and started.
- `crates/rhizo-net`: family pipes beside Unix streams, one loopback
  network per family.
- `crates/rhizo-snapshot`: format version 22 and the step from 21.
- `crates/rhizo-control`: the trailing `procs` of `run` and of a cell's
  `spawn`.
- `kernel/src/cell/procs.rs` (new): serving process requests, the
  family, exec, ends and reaping. One-line hooks in
  `kernel/src/cell/host.rs` and `handles.rs` (design D13).
- `cli/`: `rhizo run --procs`, `ps --tree`.
- `xtask`: packing `bash`, `git`, `gcc` for the workload tests;
  `xtask/src/bench.rs`; `docs/security.md`.
- No new dependency.
