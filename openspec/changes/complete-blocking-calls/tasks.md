# Tasks

Each task is one pull request, after `add-signals` is merged.

## 1. Requeue

- [x] 1.1 `FUTEX_REQUEUE` and `FUTEX_CMP_REQUEUE` (D4): host tests of each
  row of D4; a C program with four waiters, run on Linux and as a cell with
  the same output; a condition variable built as musl builds it (own code)
  whose broadcast wakes three waiters. Verify: they fail on main and pass.

## 2. Blocking writes

- [x] 2.1 Pipes and stream sockets go on from `Thread::done` (D1, D2; no
  snapshot version, D5). `files::write` ends a call with `done` set early
  unless it writes a file: these go on instead. A woken `Wait::Io` thread
  with `done` set is left for the call to end, never moved past its
  instruction twice. Host tests of each row of D2, of `writev` entries shrunk to
  below `done` between two turns, and of both kinds of send timeout; a
  property test that
  a reader of any pace gets every byte once and in order; a C program run on
  both systems; a cell suspended, saved, loaded and forked in the middle of
  a 1 MiB write. Verify: they pass, and D6's figures on both architectures.

## 3. Console writes

- [x] 3.1 (Done as 3.1 of `bound-long-calls`, which gives the CPU up only when
  it is wanted.) Console writes give up the CPU every 64 KiB (D3), and go
  on from `done` in `files::write` as 2.1's do: a cell printing
  one 16 KiB buffer 1,024 times with `writev` next to a cell that runs a slice at
  its normal pace. Verify: it fails on main, the output is whole, and the
  text of O2 in `docs/security.md` holds again.
