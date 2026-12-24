# Tasks

Each task is one pull request. No metric may get worse; `syscall`,
`pipe_rtt` and `channel_rtt` as on main.

## 1. The mechanism

- [ ] 1.1 A test and its measure: a cell that asks for channels and makes one
  long call of each kind, and the longest request of the host meanwhile
  (the asker shared with the test of #549, agreed with its owner). Verify:
  the times of the design's table on KVM replace the estimates.
- [ ] 1.2 The look, the mark in `done`, signals that wait, the open call of a
  cell with several threads (D1, D2, D4), and `getrandom`. Verify: host tests with the CPU asked for after every piece: the
  whole count, a handler runs after the call, a fatal signal ends the cell
  before it, another thread's call is served between two pieces; a cell
  suspended, loaded and copied in the middle; the request of #619 under
  5 ms on KVM.

## 2. Memory

- [ ] 2.1 `munmap`, `mprotect`, `mmap` and `brk` (D3). Verify: host tests, cut
  after every piece, compared with the same calls uncut by a property test
  over random ranges; a thread that maps in the done part keeps its memory;
  `MAP_FIXED` over memory another thread reads, on 4 CPUs; a cell suspended
  after every piece of each call ends with the memory of an uncut one.
- [ ] 2.2 `munmap` looks only at its own pages still in the snapshot (D5).
  Verify: counted before and after with 33,240 pages pending.

## 3. Files

- [ ] 3.1 `read`, `write`, `readv`, `writev` on files in memory, and long
  console writes (instead of 3.1 of `complete-blocking-calls`). Verify: as
  1.2, that task's test, and a sibling reading on the same descriptor.
- [ ] 3.2 Blocks freed in pieces (D5). Verify: as 1.2, with memory counted
  until it is free.
