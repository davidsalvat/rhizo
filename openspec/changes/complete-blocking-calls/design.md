# Design

Decided by the coordinator on 23 December 2026: D1 to D5 as written here.

Linux's behavior below was observed with a C probe on Linux 6.18, not taken
from memory; task 1.1 turns the probe into a program that runs on both.

## D1. A thread keeps the progress of its call

`Thread` has `done: u32`: the bytes the call it makes again has already
moved, 0 at any other time.

A call that waits on descriptors already goes back to its instruction and is
made again when the thread runs (`add-sockets-and-poll`, D3). A write that
has moved some bytes and must wait does the same, with `done` set. Made
again, it skips the first `done` bytes of its buffers, and when it ends it
returns `done` plus what it moved last and clears the field.

- Only the write calls look at `done`. The others pay nothing.
- It is in the thread, not beside the deadlines the kernel keeps in `Live`,
  so forks, templates and threads on several CPUs carry it with no new code.
- Nothing is held between the turns: no copy of the data, no lock, no
  reference. The buffers are read again, as Linux reads them late.
- Each turn moves at least one byte or waits, so a call always advances.
- The program may change its buffers or the entries of a `writev` between
  two turns. Bytes are read late, so it gets what is there when they are
  written. If the entries now add up to `done` or less, the call ends and
  returns `done`. Sums and offsets use checked arithmetic, as nothing read
  in one turn can be trusted in the next.

**Shared with `add-volumes`**, which landed first (its D6, format version 20)
and added the field: a `u32`, which beside the identifier does not make the
record grow. Its calls end at `files::MAX_COUNT` (`0x7fff_f000`) bytes, as
Linux's do; pipe and socket writes must be capped there too before a count
is stored.

Alternatives:

- **`done` in `Wait::Io`.** Lost when the thread wakes and becomes `Ready`,
  before it makes its call again; the kernel would need a second list like
  the one of deadlines.
- **Advance the pointer and length in the thread's registers.** No new
  field, but the program would see its registers change, and `writev` has
  no register to advance.
- **Copy the whole buffer into the kernel.** Unbounded memory per call.

## D2. When a write that moved bytes ends

| What happens after some bytes | Result | Also |
|---|---|---|
| All written | full count | |
| Descriptor is non-blocking | short count | as today |
| A signal handler runs, `SA_RESTART` or not | short count | |
| Send timeout (`SO_SNDTIMEO`) | short count | |
| Peer gone, pipe | short count | `SIGPIPE` is sent |
| Peer gone, stream socket | short count | no `SIGPIPE` |
| A buffer cannot be read | short count | |
| Another thread closed the descriptor | short count | |

With no byte moved, everything stays as it is.

Delivery must end the call **before** the handler runs: the handler may make
a write of its own, which must not start at the count of the interrupted
one. So delivery to a thread with `done` other than 0 sets its result to
`done`, clears it and moves past the instruction, whatever `SA_RESTART`
says.

If another thread closes the descriptor and opens another file under the
same number during the wait, the rest goes to the new file. **That is a
fault**: Linux keeps the first one open. Every call made again has it, before
this change too, whether it moved bytes or not. Task 0.1 of
`bound-long-calls` ends it: the close ends such calls, with their count or
`EBADF`.

**Small pipe writes stay whole.** A write of at most `PIPE_BUF` (4,096
bytes) to a pipe waits for room for all of it, so it never has a count and
two writers never mix inside one. The size that counts is that of the whole
call, not of what is left: a longer write may end with a small piece.

**Send timeouts.** Observed with `SO_SNDTIMEO` of 300 ms, 2 MiB to write
and a reader taking 64 KiB every 100 ms:

| Socket | Linux | Here |
|---|---|---|
| TCP | short count after 302 ms: the timeout bounds the whole call | the deadline of the first wait stays for the whole call |
| Unix stream | all 2 MiB after 3.2 s: it starts again after progress | a turn that moved bytes and waits again gets a new deadline |

In both, a turn that moved nothing (woken for another reason) keeps the
deadline it had: making the call again never restarts it by itself. Pipes
have no timeout.

Datagrams, `SOCK_SEQPACKET`, channel endpoints and event counters write all
or nothing, so they never have a count.

## D3. Long console writes

The console never waits, so a write to it stops after **64 KiB**, sets
`done`, and returns `Outcome::Yield` with the thread at its instruction and
runnable. Other cells run, and the call goes on. The program sees the full
count. `writev` skips `done` bytes over its entries (at most 1,024 are read
again each turn).

64 KiB is what a pipe or socket write moves at most in one turn, so it
allows no longer call than exists already. Writes up to 64 KiB, nearly all
of them, take the same path as today.

A cap that returned short would be simpler, but Linux never returns short
for a terminal or file in blocking mode, and `printf` to an unbuffered
console would lose text in programs that ignore the result.

## D4. Requeue

`futex(addr, op, wake, requeue, addr2, val3)`:

- wakes up to `wake` waiters on `addr` (0 wakes none, unlike `FUTEX_WAKE`),
  then moves up to `requeue` of the rest to `addr2`, in the order they run;
- returns the number woken **plus** the number moved, for both operations
  (observed: 1 woken and 1 moved return 2);
- `FUTEX_CMP_REQUEUE` first compares the word at `addr` with `val3`:
  `EAGAIN` if it differs, `EFAULT` if it cannot be read. `FUTEX_REQUEUE`
  reads no memory;
- a negative count or a misaligned address gives `EINVAL`.

A moved waiter keeps its bitset and timeout. Only `Wait::Futex::addr`
changes, so the snapshot format is not concerned. One pass over the cell's
threads, as a wake.

## D5. Snapshots

`add-volumes` stores `done` for a thread in any wait and brought the format
version that makes an older kernel refuse such a file (20). This change
needs no version of its own.

Alternative: **capture ends the call with its short count**, as a signal
would. No new version, but a suspend would then be visible to the program,
which it must not be.

## D6. Cost

A write that fits does one more load and compare. `cell.syscall_insns` and
the pipe round trip must not get worse. Measured in instructions, against
main at b86bd61:

| | x86_64 | AArch64 |
|---|---|---|
| system call, KPTI on | 350 → 350 | 272 → 272 |
| pipe round trip | 1,689 → 1,687 | 1,511 → 1,506 |
| channel round trip | 8,681 → 8,683 | 8,197 → 8,193 |
| loopback round trip, two sends | 7,350 → 7,361 (+0.15%) | 6,808 → 6,792 |

**The loopback round trip on x86_64 costs 11 instructions more. The
coordinator accepted a cost of this size** (then 6 per send on x86_64 and 3
on AArch64). A send that returned short lost data in programs that do not
look at the count, and the check that everything went is what tells it.

A 1 MiB write through a pipe costs less than before, since the program no
longer loops: 992,279 → 690,196 on x86_64 and 1,030,613 → 734,551 on
AArch64. That was measured once, before main was merged, with a benchmark
that is not in the repository: it is no metric, and nothing gates it.
