# Proposal

## Why

A cell has no processes: `clone` without `CLONE_VM` returns `ENOSYS`, and there
is no `execve` or `wait4`. So the tools an agent uses every day cannot run inside
it: `bash` runs every command in a child, `git` runs helpers and hooks, CPython's
`subprocess` forks or spawns, and `gcc` starts `cc1`, `as` and `ld`.

Rhizo adds no process table beside its cells: **a process is a cell.** `fork` is
the native copy-on-write copy, `execve` starts a program from the cell's files in
the same cell, and the pid is the cell's number in its domain.

This is the second version of the design. The first was written before signals
and the changes to memory and files that followed, and its budget, file tree and
fork wait could not be built any more.

## What Changes

- **`execve` in every cell**, in place, in steps that give the CPU back, `#!`
  scripts included. A failure returns its errno and the old program goes on.
  `close_range`.
- **Crews.** A cell started with `procs` is the lead of a crew: it can `fork`,
  `vfork`, `clone` without `CLONE_VM` and `clone3` with the supported flags. A
  crew is one party: its processes share files, budget and authority, and only
  their memory is kept apart.
  - One table of files behind one lock, with open descriptions, offsets, pipes
    and `epoll` instances shared as on Linux.
  - One atomic account of memory, so a crew never holds more than its lead's
    limit, and one loopback network.
  - Descriptors passed by `fork` keep the parent's grants.
- **Flat**: every process is a child of the lead in the tree, and the parent is
  kept in a record, so nesting has no depth limit and orphans need no move.
- **`wait4`, `SIGCHLD`, orphans** to the lead, and the crew ends with its lead.
- **Signals, groups and sessions** inside a crew: any process may signal any
  other. No controlling terminal and no job-control stops.
- **Host**: `rhizo run --procs`, which bounds memory, sockets and descendants if
  not told, and processes in `rhizo ps --tree`. Only a whole crew is suspended,
  saved or forked.
- **Snapshots**: format version 24. **Control protocol**: version 18.
- **Tests** on the host, in the kernel on both architectures, hostile ones, and
  workloads checked against Linux: `bash`, `git`, `subprocess`, `gcc`.
- **Benchmarks**: `proc.exec_us`, `proc.fork_us`, `proc.spawn_us`,
  `proc.shell_us`. No existing metric may get worse.

### Out of scope

- Isolation between the processes of a crew beyond their memory: a child cell is
  for that.
- `clone` with `CLONE_VM` and without `CLONE_VFORK` or `CLONE_THREAD`, namespaces,
  `CLONE_PARENT`, `CLONE_PIDFD`, `pidfd_open`, `waitid`, `ptrace`,
  `PR_SET_CHILD_SUBREAPER` and `PR_SET_PDEATHSIG`.
- Controlling terminals, `tcsetpgrp`, stops and continues.
- Sharing the pages of a private program started twice in a crew (design D4).

### Dependencies

`add-signals` (in, but for its last tasks). The order of the parts and what each
waits for is in design D13.

## Capabilities

### New Capabilities

None: processes extend `linux-abi`, `cells` and `cell-hierarchy`.

### Modified Capabilities

- `linux-abi`: `execve`, process calls, `wait4`, groups, `getppid`.
- `threads`: which clones make processes.
- `cells`: processes as cells, crews.
- `files`: the crew's files.
- `cell-hierarchy`: the mode `crew`, what a process holds.
- `snapshots`: whole crews (format version 24).
- `isolation`: what a crew keeps apart, and its bounds.
- `control-plane`: `run --procs`, crews under the host.
- `workloads`: `bash`, `git`, `subprocess`, `gcc`.
- `benchmarks`: process metrics.

## Impact

- `crates/rhizo-abi/src/process.rs`, `crates/rhizo-cell/src/procs.rs`,
  `kernel/src/cell/procs.rs`, `kernel/src/tests/procs.rs` (new).
- `crates/rhizo-cell`: the account in `quota.rs`, a load in pieces, the wait of
  its own.
- `crates/rhizo-fs`: `Tables` in two halves, the shared one behind a lock.
- `crates/rhizo-cap`: the flag `procs`, mode `crew`, the party of a cell.
- `crates/rhizo-snapshot`, `crates/rhizo-control`: the new versions.
- `kernel/src/cell`: `asks.rs`, `children.rs`, `frames.rs`, `fault.rs`,
  `sockets.rs`, one arm in `slice.rs`, and `snapshot.rs` for whole crews. Not
  `host.rs` nor `sched.rs`.
- `cli/`, `xtask`, and the text for `docs/security.md`.
- No new dependency.
