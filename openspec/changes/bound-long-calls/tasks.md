# Tasks

Each task is one pull request. No metric may get worse; `syscall`,
`pipe_rtt` and `channel_rtt` as on main.

## 0. First: a descriptor replaced under a call

- [x] 0.1 Closing or replacing a descriptor ends the pending calls of other
  threads on it (D6), before any other task. Verify: a test for each of a
  pipe, a stream socket, `accept` and a file on a volume, reading and
  writing where both exist, with the thread waiting and with it woken; each
  fails on main first, with bytes that reached the other file. A thread that
  had not made its call yet is not ended. The same with the cell saved to a
  file and loaded between the wake and the close.

## 1. The mechanism

- [x] 1.1 A test and its measure: a cell that asks for channels and makes one
  long call of each kind, and the longest request of the host meanwhile
  (the asker shared with the test of #549, agreed with its owner). Verify:
  the times of the design's table on KVM replace the estimates.
- [x] 1.2 The look, the mark in `done`, signals that wait (D1, D2), and
  `getrandom`, which other threads of its cell run beside (D4). Verify: host
  tests with the CPU asked for after every piece: the whole count, a handler runs after the call, a fatal signal ends the cell
  before it, another thread's call is served between two pieces; a cell
  suspended, loaded and copied in the middle; hostile files (`done` with bit
  30 or 31 is refused, a count before any other call changes nothing); the
  request of #619 under 5 ms on KVM, for a cell on another CPU, with two
  long calls back to back: the bound is of one piece, not of one call.

## 2. Memory

- [x] 2.1 `munmap`, `mprotect`, `mmap` and `brk` (D3), and the open call of a
  cell with several threads (D4). Verify: host tests, cut
  after every piece, compared with the same calls uncut by a property test
  over random ranges, also where memory runs out and with the cell saved after
  its first pieces; no hole in a range that `MAP_FIXED` replaces; a thread that maps in the done part keeps its memory;
  signals and faults between two pieces; on 4 CPUs, one thread unmaps what
  another maps, and `MAP_FIXED` over memory another thread reads, while the
  host asks for the cell and saves it; code that maps other code over itself; a loaded count before `mprotect` skips
  no check for write-and-execute pages.
- [x] 2.2 `munmap` in a cell with a memory limit counts only its own pages
  still in the snapshot (D5). Verify: counted before and after with 33,240
  pages pending.

## 3. Files

- [x] 3.1 `read`, `write`, `readv`, `writev` on files in memory, and long
  console writes (instead of 3.1 of `complete-blocking-calls`). Verify: as
  1.2, that task's test, a sibling reading on the same descriptor, and a list that shrinks, grows or
  holds less than was moved between two pieces.
- [x] 3.2 Freeing a file's blocks measured, and left whole (D5): under 5 ms for
  all the files a cell can hold. Verify: the times of 240 MiB on three
  machines, in D5.
