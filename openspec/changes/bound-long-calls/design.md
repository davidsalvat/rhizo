# Design

## Context

Instructions per unit were counted under `-icount` with a throwaway cell
that makes each call on 32 MiB, on both architectures, with the code of
`bound-file-copies` and of blocking writes. "Largest" is for a cell holding
1 GiB. Times are **estimates**: 3 instructions per nanosecond, except for
`getrandom`, where #619 saw a call of 32 MiB (847 M instructions) last at
least 107 ms: at most 8 per ns, so its time here is a lower bound. Work bound by memory, such as zeroing, may take longer
than its count says, and the first touch of guest memory costs the VMM a
page fault more. Task 1.1 measures the times on KVM.

| Call | Unit | x86_64 | AArch64 | Largest in one call | Time |
|---|---|---|---|---|---|
| `getrandom` | KiB | 25,852 | 26,728 | 1 GiB | 3.4 s or more |
| `mmap`, `brk`, anonymous (2 MiB pages) | 4 KiB | 520 | 202 | 1 GiB | 45 ms |
| `mprotect` over reserved addresses (maps and zeroes) | 4 KiB | 735 | 395 | 1 GiB | 64 ms |
| `mprotect` of 2 MiB pages (steps of 4 KiB) | 4 KiB | 85 | 75 | 1 GiB | 7 ms |
| `mprotect` of 4 KiB pages | page | 473 | 415 | 1 GiB | 41 ms |
| `munmap`, `mmap` with `MAP_FIXED`, 4 KiB pages | page | 364 | 302 | 1 GiB | 32 ms |
| `munmap` of 2 MiB pages | 4 KiB | 1.6 | 1.3 | 1 GiB | 0.1 ms |
| `munmap` of nothing | GiB | 1.2 | 1.0 | 128 TiB | under 0.1 ms |
| `munmap` in a cell with pages still in its snapshot | page of the snapshot | 82 | not counted | 1 GiB | 7 ms |
| `write` of new blocks | 4 KiB | 2,444 | 2,488 | 256 MiB | 53 ms |
| `write` over old blocks | 4 KiB | 1,142 | 1,203 | 256 MiB | 25 ms |
| `read` | 4 KiB | 771 | 866 | 256 MiB | 17 ms |
| `mmap` of a file, its first time | 4 KiB | 2,867 | 2,931 | 256 MiB | 63 ms |
| the same again | 4 KiB | 758 | 696 | 256 MiB | 17 ms |
| `ftruncate` to 0, blocks shared with the page cache | 4 KiB | 14 | 16 | 256 MiB | 0.3 ms |
| last `close` or `unlink` of a file | 4 KiB | 168 | 178 | 256 MiB | 4 ms |
| `writev` of 1,024 entries, 1 byte each | call | 1.1 M | 1.0 M | as shown, plus its bytes | 0.4 ms |
| `getdents64`, 64 KiB | call | 0.9 M | 0.9 M | as shown | 0.3 ms |

Two long pieces of work are not calls, and this change does not cover them:

| Host work | Unit | x86_64 | AArch64 | At 1 GiB | Time |
|---|---|---|---|---|---|
| the end of a cell with 4 KiB pages (from `munmap`; 2 MiB pages cost almost nothing) | page | 300 to 360 | 300 | 1 GiB | 26 to 32 ms |
| the first copy of a cell loaded from a file and resumed lazily: every page still pending is copied in first | MiB | 132,000 | 165,000 | 1 GiB | 45 to 56 ms |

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
- **the slice is over:** the clock has passed the end of the slice.

The second is needed as much as the first. On a VM with one CPU the host
runs on that CPU, so it claims nothing: it waits for the slice to end.

If either holds, the call stores its progress (D2), the thread goes back to
its instruction and stays runnable, and the call gives `Outcome::Yield`.
Otherwise it goes on with the next piece. So a call that nobody waits for
is not cut, and pays one look per piece.

Every turn does at least one piece, so a call always ends, however often
the host asks.

| Work | Piece | Most instructions in it |
|---|---|---|
| `getrandom` | 16 KiB | 0.43 M |
| `read`, `write`, `readv`, `writev`, console | 64 KiB, or 1,024 entries | 1.1 M |
| memory calls | up to the next 2 MiB boundary | 1.5 M (a file's first `mmap`) |
| freeing a file's blocks (D5) | 512 blocks | 0.1 M |

The bound: **1.5 M instructions between two looks, about 0.5 ms**, a tenth
of the 5 ms that #549 and the parts of `tree-in-parts` take. Console steps
also write to a device, whose time is the VMM's.

**Nothing is added to a short call.** Both questions, the clock's included,
sit between two pieces, so a call of one piece asks neither. `syscall`,
`pipe_rtt` and `channel_rtt` must be as on main.

`rhizo-abi` gets the look as one method of `Services`, so host tests can
ask for the CPU at any piece.

## D2. Progress, signals and snapshots

`Thread::done` holds the progress: bytes, or 2 MiB units of address space
for memory calls, which stop only at a 2 MiB boundary.

**Signals.** Today a signal turns `done` into the result of the call. That
is right for a write that waits, and wrong here: Linux does not end a
`munmap` or a `read` of a file at a signal, and a number of pages is no
result. So bit 31 marks a call that goes on by itself; counts end at
`0x7fff_f000`, so it is free. While it is set:

- a signal that ends the cell does so between two pieces;
- any other waits for the end of the call, as it does today.

A call that also waits for a disk keeps its present behavior while it
waits: its count is not marked then.

**Snapshots: no new format version.** The mark never leaves memory. When a
cell is suspended between two pieces:

| Call | In the snapshot | Why it is right |
|---|---|---|
| `read`, `write` and the like | the count, unmarked | A runnable thread with a count goes on from it, as after a volume's wait. Loading marks it again: runnable and not 0 |
| `getrandom` | nothing: made again from its start | the bytes are random either way |
| `munmap`, `mprotect` | the same | What is done is a hole, or has its new permission. Doing it again changes nothing, and other threads map in between only after a load, which is the order "their call, then this one" |
| `mmap` with `MAP_FIXED` | the same | it unmaps its range first, as it does today |
| `mmap` elsewhere, `brk` that grows | the same, after the suspend unmapped its part | see below |

The last row is the hard one: made again, the call would find its own pages
where it wants to map. The suspend unmaps the part first. Nobody was told
its address, and its pages are zero, so nothing is lost. That costs almost
nothing with 2 MiB pages. If memory is so split that the call got 4 KiB
pages only, it is about 32 ms at 1 GiB, in one hold of the host: rare, and
known. A copy of a running cell needs none of this: it keeps the mark.

An older kernel reads such a file rightly, as it holds nothing new.

## D3. Memory calls keep their meaning

These return no count, so a program must not see that they were cut.

- **Checks come first, over the whole range.** `munmap` walks its range
  today to refuse part of a 2 MiB page. Only the pages at its two ends can
  lie partly outside, so two translations do. `mprotect` with
  `PROT_WRITE | PROT_EXEC` checks every page: its check is cut like its
  work, with a second mark, bit 30, for "still checking".
- **A part done is not done again** while the cell stays in memory.
- **Ranges change at the end**, as now: write-or-execute and wipe ranges
  are set by the last piece, computed again by it.
- **A failure in the middle.** `mmap` undoes what it mapped, also in
  pieces: bit 30 marks the way back. `munmap` and `mprotect` leave what is
  done, as Linux's `mprotect` does.
- **Memory is asked for once**, by the first piece, as `can_map` does now.
  Another cell can still take it before the last, and then the call fails
  as it does today when memory runs out.

## D4. The other threads of the cell

Today a call holds the cell's lock to its end: other threads compute, but
their calls and page faults wait. How much of that must stay depends on
the call.

**Others go on:** `getrandom`, `pread64`, `pwrite64` and the console. Their
progress is only a count. Siblings make calls and take page faults between
two pieces, so a thread that asks for seconds of random bytes no longer
stops them for seconds.

**Others wait:**

- *memory calls*, or a thread could map inside another's `munmap`, or meet
  the hole that `MAP_FIXED` opens for a moment, which would end the cell;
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
  It is not looked into first, as the hole it met may be the call's.

This is looked at only where a cell has several threads and takes its lock
already. A cell with one thread pays nothing.

## D5. What is not cut by a piece of the range

- **A file's blocks.** `ftruncate`, `close` and `unlink` take the blocks out
  of the file at once, so every reader sees the change, and the same call
  frees them in pieces. What is left to free is kept with the cell's files
  and counts against its memory until it is freed. A suspend frees it
  first: 4 ms at most.
- **Pages still in the snapshot.** `munmap` looks at every one of them on
  each call, whatever its length. It is made to look only at those of its
  range, if they are sorted by address. If not, the pass is cut as above;
  task 2.2 finds out.

## Alternatives

- **Return short from `read`, `write` and `getrandom`** (named in #619). A
  regular file never gives a short count on Linux before its end, and
  programs that rely on it lose data: the reason for blocking writes.
- **Interrupts taken inside calls.** The kernel would need every lock and
  global to stand one, for a few long loops.
- **Lazy anonymous memory** makes `mmap` short, and moves the work to page
  faults. It changes what a cell pays at each first touch and how memory is
  promised: a decision of its own.
- **`munmap` made again from its start.** The part already done is a hole,
  passed quickly, but another thread may have mapped there: it would lose
  its memory.
- **A fixed budget per turn, without a look** (D3 of
  `complete-blocking-calls`). A long call then loses its CPU also when
  nobody wants it.
