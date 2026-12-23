# Tasks

Each task is one pull request, after `add-signals` is merged.

## 1. Requeue

- [ ] 1.1 `FUTEX_REQUEUE` and `FUTEX_CMP_REQUEUE` (D4): host tests of each
  row of D4; a C program with four waiters, run on Linux and as a cell with
  the same output; a condition variable built as musl builds it (own code)
  whose broadcast wakes three waiters. Verify: they fail on main and pass.

## 2. Blocking writes

- [ ] 2.1 `Thread::done`, pipes and stream sockets (D1, D2), and the
  snapshot version (D5; ask the coordinator for its number before
  starting): host tests of each row of D2, of `writev` entries shrunk to
  below `done` between two turns, and of both kinds of send timeout; a
  property test that
  a reader of any pace gets every byte once and in order; a C program run on
  both systems; a cell suspended, saved, loaded and forked in the middle of
  a 1 MiB write. Verify: they pass, and D6's figures on both architectures.

## 3. Console writes

- [ ] 3.1 Console writes give up the CPU every 64 KiB (D3): a cell printing
  one 16 KiB buffer 1,024 times with `writev` next to a cell that runs a slice at
  its normal pace. Verify: it fails on main, the output is whole, and the
  text of O2 in `docs/security.md` holds again.
