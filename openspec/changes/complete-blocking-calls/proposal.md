# Proposal

## Why

Three system calls differ from Linux in ways programs notice, found in a
review of the calls a hostile cell controls:

- **A blocking write returns short.** `write` on a blocking pipe or stream
  socket takes what fits (at most 64 KiB) and returns. Linux waits and
  returns the full count, and programs that do not loop lose data.
- **A console write can hold a CPU.** `writev` with 1,024 entries that name
  one large buffer prints 1,024 times the cell's memory in one call, with
  interrupts masked. `docs/security.md` (O2) says the time of a call is
  bounded by what the cell holds; this call is not.
- **`FUTEX_REQUEUE` is missing.** musl 1.2.5 passes the waiters of a
  condition variable on with it (`unlock_requeue` in
  `src/thread/pthread_cond_timedwait.c`). It tries the private and the
  shared operation and has no other fallback, so with two waiters or more
  `pthread_cond_broadcast` leaves all but the first asleep for ever.

## What Changes

- A thread keeps how many bytes the call it makes again has moved. A
  blocking write to a pipe or stream socket goes on until all is written; a
  long console write gives up the CPU every 64 KiB and goes on.
- `futex` gains `FUTEX_REQUEUE` and `FUTEX_CMP_REQUEUE`.
- Snapshots carry the count, as `add-volumes` made them do (format 20).

### Out of scope

`FUTEX_WAKE_OP`, priority-inheritance futexes, `MSG_WAITALL`, and
`epoll_wait`'s own cost per call.

## Capabilities

### Modified Capabilities

- `linux-abi`: blocking writes complete.
- `isolation`: long console writes give up the CPU.
- `threads`: requeue operations.
- `snapshots`: a write part way through.

## Impact

`rhizo-cell` (`threads.rs`), `rhizo-abi` (`lib.rs`, `poll.rs`, `sockets.rs`,
`files.rs`, `threads.rs`, `signals.rs`), `rhizo-snapshot`. It lands after
`add-signals`, which changes the same files. `add-volumes` D6 uses the same
count.
