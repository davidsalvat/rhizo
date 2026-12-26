# Design

Signals are the first half of wave W9; processes (`add-cell-processes`)
are the second and build on this one. The coordinator decided:

1. Signals and processes are reinterpreted natively, not copied from
   Linux's model of users and process tables.
2. Snapshot format version 22 is this change's (D11); no other number is
   used.
3. The control protocol's additions are version 10's, reserved by the
   coordinator: a version-9 frame cannot carry them (`encode_as(9)`
   returns `Error::Version` for a `kill` with a signal; see D9 and As
   built).
4. Each part lives in new files: `kernel/src/cell/signals.rs`,
   `crates/rhizo-abi/src/signals.rs` and `crates/rhizo-cell/src/signals.rs`.
   The hotspots `kernel/src/cell/{live,sched,host}.rs` take one-line
   hooks only, each named in D10.
5. No benchmarked path regresses; the check for a pending signal costs
   nothing on the return to a cell when none is pending.
6. A signal never crosses a domain without a grant.

## D1. A signal is a notice from the kernel to a cell

Linux lets a process signal any process of the same user. Rhizo has no
users: authority is the cell tree and the grant table
(`add-cell-hierarchy`). So a signal is a **notice**: a small message
from the kernel, carrying a number and a `siginfo_t`, that the kernel
delivers to a cell's thread by running its handler or by applying the
default action. It has three kinds of sender:

- **The kernel itself**: a fault it does not resolve (`SIGSEGV`,
  `SIGBUS`, `SIGILL`, `SIGFPE`, `SIGTRAP`), a write without a reader
  (`SIGPIPE`), the cell's timer (`SIGALRM`), and, with
  `add-cell-processes`, a child's end (`SIGCHLD`).
- **The host**: `rhizo kill --signal`, Ctrl-C in `rhizo attach` (D9).
- **A cell**, through `kill`, `tgkill` and `tkill`, and only to:
  - itself;
  - its descendants in the cell tree: authority flows down (spec
    `cell-hierarchy`), and a parent may already kill its subtree;
  - a cell on which it holds a cell handle with the new **`signal`
    right** (`Rights::SIGNAL`, bit 12 of `rhizo_cap::Rights`). This is
    the only way a signal reaches an ancestor, a sibling or another
    domain, and it needs a grant from the host or from a cell that
    holds the right.

The `signal` right is a flow to the cell, so it joins `TO_CELL` in
`rhizo-cap`'s grants beside `input` and `control`: the exposure check
(spec `cell-hierarchy`, exposure ceilings) applies to it, and it can be
derived, passed over a channel and revoked like any right. It allows
every signal, `SIGKILL` included, which ends the cell exactly as the
`control` right's kill does; it allows nothing else.

Alternatives:

- **Linux's rule, every cell of the same domain**. Rejected: a domain
  is a tenant, not a trust boundary between its agents; a module child
  could then kill its agent's other modules.
- **Reuse the `control` right**. Rejected: `control` also suspends,
  re-parents and narrows. A supervisor that may interrupt a cell should
  not be able to move it.
- **Signals as channel messages** (the cell reads its signals from
  `/run/rhizo/inbox`). Rejected as the only form: unmodified programs
  install handlers and expect them to run. A later change may add a
  descriptor form (`signalfd`) over the same state.

## D2. Signal state is cell state

Rule 6 of `AGENTS.md`: per-cell state must be serializable. The state is
plain data in `crates/rhizo-cell/src/signals.rs`, so `rhizo-snapshot`
encodes it without knowing the ABI:

```text
Signals
  actions   [Action; 64]       handler, flags, mask, restorer per signal
  pending   u64                signals sent to the cell (process-directed)
  queued    Vec<Queued>        real-time signals with their siginfo,
                               at most 64 (RT_QUEUED_MAX)
  infos     [Info; 31]         the siginfo of each pending standard signal
  threads   Vec<ThreadSignals> per thread: tid, mask, pending (thread-
                               directed), alternate stack, the blocking
                               call's saved mask, wait set or remaining-
                               time pointer (D6)
  interval  u64                ITIMER_REAL's interval, ns (0: one shot)
```

- `Cell` gets one field, `signals: Option<Box<Signals>>`. It stays
  `None` until the cell first changes an action or a mask, arms its
  timer, sets an alternate stack, or receives a signal whose default
  action is not to ignore it. A cell that never touches signals has no
  record, and a copy, snapshot or thread switch of it moves nothing
  more.
- The timer's deadline is the one piece the scheduler must see, so it
  lives in `Threads` (`crates/rhizo-cell/src/threads.rs`) as
  `alarm: u64` (`u64::MAX`: none), and `Threads::wake_at` folds it in.
  Sleeping cells are then woken for their timer by the scheduler's
  existing sleep list, and `kernel/src/cell/sched.rs` does not change.
  `Threads::next(now)` reports a due timer as something to run, even
  when every thread waits.
- The record is kernel memory the cell causes: it counts against the
  cell's memory limit as its thread records do (spec `cell-hierarchy`,
  everything a cell takes is charged), about 2.5 KiB plus 48 bytes per
  thread and 128 bytes per queued real-time signal. A call that would
  create or grow it past the limit fails with `ENOMEM` (`EAGAIN` for a
  queued signal, as Linux's queue limit).
- Thread identifiers in `threads` follow the threads; a thread's entry
  goes with the thread.

Alternatives:

- **Fields in `Thread`** for the per-thread mask and pending set.
  Rejected: every thread switch copies `Thread` (spec `threads`, thread
  switches copy little), and most threads never see a signal.
- **State in `rhizo_abi::Abi`**. Rejected: `Abi` is not in snapshots, and
  `rhizo-snapshot` does not depend on `rhizo-abi`.

## D3. The calls

All in `crates/rhizo-abi/src/signals.rs`, numbers of both conventions in
the dispatch table of `lib.rs`:

| Call | Behaviour |
|---|---|
| `rt_sigaction` | Linux's `struct kernel_sigaction` (`sa_handler`, `sa_flags`, `sa_restorer`, `sa_mask`), `sigsetsize` 8 (`EINVAL` otherwise). Flags kept: `SA_SIGINFO`, `SA_RESTART`, `SA_NODEFER`, `SA_RESETHAND`, `SA_ONSTACK`, `SA_RESTORER`, `SA_NOCLDSTOP`, `SA_NOCLDWAIT` (the last two used by processes). `SIGKILL` and `SIGSTOP` refuse a change (`EINVAL`). |
| `rt_sigprocmask` | `SIG_BLOCK`, `SIG_UNBLOCK`, `SIG_SETMASK` on the calling thread's mask; `SIGKILL` and `SIGSTOP` never blocked. Unblocking a pending signal delivers it before the call returns to the cell (D4). |
| `rt_sigreturn` | D5. |
| `rt_sigpending` | The thread's and the cell's pending sets, blocked ones. |
| `rt_sigsuspend`, `pause` (x86_64) | Wait with a temporary mask until a handled signal runs; `EINTR`. |
| `rt_sigtimedwait` | Take a pending signal of the set, or wait for one until the timeout (`EAGAIN`), filling `siginfo_t`. |
| `sigaltstack` | The thread's alternate stack (`SS_DISABLE`, `SS_ONSTACK` read back, `EPERM` while on it, `ENOMEM` below `MINSIGSTKSZ`). It returns 0 and does nothing today. |
| `kill`, `tgkill`, `tkill` | D8. `kill(pid)` names a cell by its number in the caller's domain (spec `linux-abi`, identifiers per domain); `kill(0)` and negative numbers name process groups, which this change has not: they name the caller alone (`kill(0)`, `kill(-getpid())`) or nothing (`ESRCH`) until `add-cell-processes`. `tgkill` names a thread of a cell, `tkill` a thread of the caller. Signal 0 checks without sending. |
| `pidfd_send_signal` | On a descriptor of a `/run/rhizo/cell/<label>` entry: signals the cell the handle names, if it holds `signal`; `info` must be null and `flags` 0 (`EINVAL`); `EBADF` on any other descriptor. The way to reach a cell of another domain, whose number is never visible. |
| `setitimer`, `getitimer` | `ITIMER_REAL` with Linux's rounding to the timer's resolution; `ITIMER_VIRTUAL` and `ITIMER_PROF`: `EINVAL`. |
| `alarm` (x86_64) | `ITIMER_REAL` in seconds, as glibc's AArch64 `alarm` does with `setitimer`. |
| `ppoll`, `pselect6`, `epoll_pwait` | Their signal mask is the thread's while it waits and is put back on return, or after the handler of a signal that ended the wait (saved in the frame). |

`timer_create`, `signalfd`, `rt_sigqueueinfo` and `rt_tgsigqueueinfo`
stay unimplemented (`ENOSYS`, reported as unsupported calls): coreutils'
`timeout` falls back to `alarm`, CPython and libuv use handlers and a
wake-up pipe.

## D4. Delivery, and why it costs nothing when nothing is pending

A signal becomes **pending** on a cell or on one of its threads. It is
**delivered** by the kernel, on the CPU running the cell, just before
the cell's code runs again. The design keeps the per-call return path as
it is: `run_slice` (`kernel/src/cell/slice.rs`) handles
`Outcome::Resume` with `continue`, and that arm gets no new test.
Instead, delivery happens only on paths that are already slow:

1. **A call that makes a signal pending for its own cell** (`kill` of
   itself, `tgkill`, `raise`, a write that raises `SIGPIPE`, a
   `rt_sigprocmask` or `rt_sigreturn` that unblocks one) returns a new
   `Outcome::Signal`. `run_slice` and the gang loop deliver it and go
   on, in the same slice. The arm comes after `Resume`, so the common
   arm's code does not change.
2. **The start of a slice**: after `threads.next(now)` picks a thread,
   one test of `cell.signals.is_some() || threads.alarm <= now` (the
   timer is folded into a word `Threads` already reads). Signals posted
   by the host (D8) while the cell was off the CPU, and a due timer, are
   delivered here. A slice is thousands of calls long at most, not one.
3. **A timer interrupt** (`Trap::Interrupt`): the same test, for a
   thread that loops without calls while its timer expires or another
   CPU's thread of its gang sends it a signal. Delivery latency is at
   most one tick.
4. **A fault** the kernel does not resolve (D7).

Which thread: a thread-directed signal (`tgkill`, `tkill`, faults,
`SIGPIPE`) goes to its thread. A cell-directed one goes to the current
thread if it does not block it, else to the first thread in the cell's
order that does not; if all block it, it stays pending on the cell.

Delivery of one signal, in `kernel/src/cell/signals.rs` over the
library's pure functions:

- Ignored (`SIG_IGN`, or `SIG_DFL` whose default is to ignore): dropped,
  unless a block holds it, as on Linux. One directed to a thread is kept
  while that thread blocks it; one for the cell while any of its threads
  does (POSIX leaves the process-directed case open; Linux looks at the
  thread the sender named, which a cell's sender cannot). A kept one is
  never delivered and wakes nothing. It is dropped once no block holds
  it while it is still ignored (when a thread's mask changes, and before
  any delivery), and when `sigaction` sets an action that ignores it,
  and when the last thread that blocks it exits, its room given back.
  `sigwait`, `sigtimedwait` and `signalfd` take it while blocked, which
  is how supervisors wait for `SIGCHLD`.
- Default action `terminate`: the cell ends (D7).
- A handler: the thread's FP/SIMD state goes to memory if this CPU
  holds it (`fp_save_thread`, design D1 of `lazy-fp-switch`), the frame
  is written on the cell's stack (D5) through the cell's page tables
  and its pager, so a lazily resumed or copy-on-write stack page comes
  in as for any write, and the thread's registers are set to enter the
  handler. If the frame cannot be written (no stack, unmapped, beyond
  the memory limit), the cell gets `SIGSEGV` with its default action,
  as on Linux.
- Several pending signals: the lowest number first, synchronous faults
  before everything; each handler entered builds its frame on the last
  one's, so they run in that order as Linux runs them.

Alternatives:

- **A test on every return to the cell** (Linux's `TIF_SIGPENDING`).
  Rejected: it adds instructions to every system call, which the
  instruction gate (spec `benchmarks`) and `cell.syscall_ns` would
  count, and Rhizo has slow paths that already see every way a signal
  can become pending.
- **Interrupting the target CPU at once** (an inter-processor interrupt
  per signal). Rejected: one tick of latency is within what programs
  expect of an asynchronous signal, and it adds no interrupt traffic.

## D5. Frames and `rt_sigreturn`

The frame has Linux's layout on each architecture, because programs read
it: CPython's `faulthandler` and Rust's stack-overflow handler read
`si_addr`, unwinders walk through `ucontext_t`, and glibc's restorers
assume where the frame is.

**AArch64** (`struct rt_sigframe`: `siginfo_t` then `ucontext_t`):

- `uc_mcontext` holds `x0`–`x30`, `sp`, `pc`, `pstate` and
  `fault_address`, then in `__reserved` a `fpsimd_context` record
  (magic `0x46508001`, 528 bytes: `fpsr`, `fpcr`, `v0`–`v31`), an
  `esr_context` for faults, and the terminating null record. No SVE
  record: cells are not told of SVE (`AT_HWCAP`).
- A frame record `{x29, x30}` above it, `sp` 16-byte aligned; the
  handler starts with `x0` = signal, `x1` = `&info`, `x2` = `&uc`,
  `x29` at the frame record, `x30` = the restorer.
- **The return page.** glibc installs AArch64 handlers without
  `SA_RESTORER` and relies on the vDSO's `__kernel_rt_sigreturn`.
  Rhizo has no vDSO, so the kernel maps one read-only, executable page
  at `USER_END` (`0x0000_7fff_ffff_f000`), the page just above every
  address a cell can map, holding `mov x8, #139; svc #0`, and sets `x30`
  to it when the action has no restorer. One frame for every cell,
  filled once at boot, mapped into a cell at its first `rt_sigaction`
  that installs a handler without `SA_RESTORER`; it holds no data,
  is never in a snapshot, and is mapped again at resume and in copies.
  `munmap` and `mprotect` cannot reach it (they stop at `USER_END`).

**x86_64** (`struct rt_sigframe`: `pretcode`, `ucontext_t`,
`siginfo_t`):

- `uc_mcontext` is Linux's `struct sigcontext`; its `fpstate` points to
  the FP area, 64-byte aligned below the frame, in the format the
  kernel's FP switch saves (`fxsave`'s 512 bytes, or `xsave` with
  Linux's software-reserved bytes, `FP_XSTATE_MAGIC1` and the trailing
  `FP_XSTATE_MAGIC2`) so that glibc's and libgcc's readers find what
  they expect.
- 128 bytes of red zone are skipped below the interrupted `rsp`; at
  entry `rsp + 8` is 16-byte aligned, `[rsp]` = `sa_restorer`,
  `rdi`/`rsi`/`rdx` = signal, `&info`, `&uc`, `rax` = 0, the direction
  flag clear and the FP state initialised, as on Linux.
- `SA_RESTORER` is required: an action with a handler and no restorer
  returns `EINVAL`. glibc and musl always set it, and a return page at
  the top of the x86_64 lower half would expose the `SYSRET`
  non-canonical return erratum (why Linux leaves that page unmapped).

**`rt_sigreturn`** reads the frame at the thread's `sp` (AArch64) or
`sp - 8` (x86_64, after the handler's `ret` popped `pretcode`) through
`rhizo-cell`'s user-memory access, then loads **only what a cell may
set** (spec `isolation`, state the kernel loads stays the cell's):

- AArch64: `pstate` keeps only `NZCV` (and `SSBS`), and is forced to
  EL0t with interrupts unmasked, exactly as `enter_user` builds it; `sp`
  and `pc` must be in the lower half, else `SIGSEGV`. The
  `fpsimd_context` must carry its magic and size, and `fpcr` only the
  bits a cell may set (`msr fpcr` at EL0 sets them anyway).
- x86_64: `rflags` takes only Linux's `FIX_EFLAGS` bits
  (`AC|OF|DF|TF|SF|ZF|AF|PF|CF|RF`), `cs` and `ss` are forced to the
  cell's selectors, `rip` and `rsp` must be canonical lower-half
  addresses, else `SIGSEGV`; the FP area must pass the checks the CPU's
  restore instruction would fault on (`MXCSR` reserved bits, `xsave`
  header), checked before it is loaded, so the kernel never takes an
  FP restore fault.
- The mask comes back from `uc_sigmask` (never blocking `SIGKILL` or
  `SIGSTOP`), and the alternate stack from `uc_stack`.

A frame that fails any check is a `SIGSEGV` forced to its default
action: the cell ends, the kernel is unchanged.

Alternatives:

- **A Rhizo-specific frame**. Rejected: unmodified binaries read it.
- **A vDSO on AArch64**. Rejected for now: one page of two instructions
  does the only thing glibc needs of it; a vDSO is a larger image to
  build, map and keep in step with libc's expectations.

## D6. Interrupted calls

A handler that runs while a thread waits ends the wait as Linux does.
The thread's wait kind (`rhizo_cell::Wait`) says what it was:

- `Wait::Io` (reads, writes, `accept`, `connect`, `recv`, `send`,
  `poll`, `select`, `epoll_wait`): the thread is already back at its
  system-call instruction (design D3 of `add-sockets-and-poll`). With
  `SA_RESTART`, and for calls Linux restarts, it stays there and makes
  the call again after `rt_sigreturn`; otherwise its result is `EINTR`
  and its `pc` moves past the instruction. The call number is read from
  the saved registers, which still hold it.
- `Wait::Sleep` from `nanosleep` and `clock_nanosleep`: `EINTR`, and the
  remaining time is written where the call asked. The pointer is kept
  in the thread's signal record when the sleep starts, only in a cell
  that has a signal record: a cell without one has no handler, so no
  sleep of it can be interrupted with `EINTR`.
- `Wait::Futex`: `EINTR` (glibc's callers retry; POSIX allows a
  spurious wake-up).
- `rt_sigsuspend`, `pause`, `rt_sigtimedwait`: as D3.

No new `Wait` kind is added: the signal calls that wait use
`Wait::Sleep` with their deadline (`u64::MAX`: none), and the thread's
signal record says which call it is.

## D7. Signals the kernel raises, and how a cell ends by one

- **Faults** (`Trap::Fault` that no lazy page, stack growth, copy on
  write, emulation or write-or-execute range resolves): AArch64 data and
  instruction aborts give `SIGSEGV` (`SEGV_MAPERR` for a translation
  fault, `SEGV_ACCERR` for a permission fault), alignment faults
  `SIGBUS`, undefined instructions `SIGILL`, `BRK` `SIGTRAP`; x86_64
  `#PF` `SIGSEGV`, `#GP` `SIGSEGV` (address 0), `#UD` `SIGILL`, `#DE`
  and `#XM` `SIGFPE`, `#BP` and `#DB` `SIGTRAP`, `#AC` `SIGBUS`. A fault
  signal that is blocked or ignored takes its default action, as on
  Linux, so a cell cannot loop on a fault it cannot handle. The
  exception report on the console stays for faults that end the cell.
- **`SIGPIPE`**: a write or `send` on a pipe or stream socket without a
  reader raises it on the writing thread besides returning `EPIPE`,
  except with `MSG_NOSIGNAL`. Writes to `/run/rhizo` entries (channels,
  cell input) only return `EPIPE`: they are Rhizo objects, not Linux
  pipes. Programs that ignore `SIGPIPE` (CPython, Node.js) see no
  change. The programs of `cells/` are checked natively on Linux
  (`cells/expected.rs`), so they already behave as Linux makes them.
- **`SIGALRM`**: the timer of D3, delivered when `Threads::next` reports
  it due (D4); `ITIMER_REAL` re-arms with its interval.
- **Default actions**: terminate for `SIGHUP`, `SIGINT`, `SIGQUIT`,
  `SIGILL`, `SIGTRAP`, `SIGABRT`, `SIGBUS`, `SIGFPE`, `SIGKILL`,
  `SIGUSR1`, `SIGSEGV`, `SIGUSR2`, `SIGPIPE`, `SIGALRM`, `SIGTERM`,
  `SIGSTKFLT`, `SIGXCPU`, `SIGXFSZ`, `SIGVTALRM`, `SIGPROF`, `SIGIO`,
  `SIGPWR`, `SIGSYS` and the real-time signals; ignore for `SIGCHLD`,
  `SIGURG`, `SIGWINCH` and the stop and continue signals (see out of
  scope: no cell is stopped by a signal).
- **Ending by a signal** is a new `Ending::Signal(n)` of the kernel's
  cells (`kernel/src/cell.rs`). Faults keep `Ending::Fault` and record
  their signal. Observers and the host read the state they read today
  (`killed`, or `fault` for faults); the host also reads, in version 10,
  the signal number in the trailing byte of `ended` (D9). The host's kill without a
  signal stays `Ending::Killed` and means `SIGKILL` where a signal
  number is shown.

## D8. Signals between cells

`kill`, `tgkill` and `tkill` run on whatever CPU runs the sender:

1. **Resolve** under the sockets' lock, which already guards the tree
   and the grant table for system calls (spec of `kernel/src/cell/
   handles.rs`): the number names a cell of the caller's domain (spec
   `linux-abi`, identifiers per domain). It is allowed if it is the
   caller, one of its descendants, or a cell on which the caller holds
   a grant with `signal`. Through a grant, `kill` takes the target's
   number as the grant's holder sees it: a cell of another domain is
   named through its handle's `/run/rhizo/cell/<label>` entry, opened
   and given to `pidfd_send_signal` as Linux's process descriptors are
   (D3), never by a number, because no number of another domain is
   visible. Anything not
   allowed is `ESRCH` (whether it exists or not, so nothing is learned
   of cells the caller has no authority over), except a cell of the
   caller's domain it can see in its own `/run/rhizo/cell/` without the
   right, which is `EPERM`.
2. **The caller itself**: pending at once, `Outcome::Signal` (D4).
3. **Another cell**: a notice `{target, signal, siginfo}` goes into the
   kernel's notice table (`kernel/src/cell/signals.rs`, a `Global`
   behind the sockets' lock), and the atomic `NOTICES` is set; CPU 0 is
   woken if it idles. A standard signal to the cell coalesces with one
   already waiting for the same target and signal, so the table cannot
   grow by repetition. Notices that name a thread or carry a real-time
   signal do not coalesce away, since the thread numbers come from the
   sender: at most 64 of them wait per target, then `EAGAIN`. Each
   sending domain may have at most 1024 notices waiting (`EAGAIN` past
   it), so one domain never uses up another's room. The table is bounded
   by 32 KiB per domain with notices waiting (a notice is 32 bytes), and
   the host empties it at every pass.
4. **The host posts them** from `Host::serve_notices` (hook H1 of D10,
   see As built): for each
   notice, `with_live(target)` puts the signal into the target's record
   (creating it, charged to the target) and, if a thread waits in a way
   the signal ends (D6), makes it runnable and files it again; the slice
   that runs it delivers it (D4, 2). A target running on another CPU is
   taken back at the end of its slice by `take_cell`, as for any host
   operation. A suspended target keeps standard signals as a pending set
   in the host's record of it (`rhizo_cell::signals::Held`), applied at
   its resume:
   - those to the cell coalesce by signal, at most 31;
   - at most 64 name a thread, coalesced by thread and signal; the next
     ones are dropped.
   That is at most 95 notices of 32 bytes per suspended cell, 3040
   bytes. Real-time signals to a suspended target are dropped, although
   the sender's call returned 0. The host does not know a suspended
   cell's threads, since its snapshot is the control kernel's, so it
   cannot drop a thread the cell does not have before the resume. `SIGKILL` waits
   there as the others do and ends the cell at its resume: the host holds
   no snapshot to drop, the control kernel does. Once the host tells the
   control kernel (task 3.2), `SIGKILL` ends a suspended cell at once, as
   `rhizo kill` does. A target that ended is skipped.

`siginfo_t` says nothing of another domain: `si_pid` is the sender's
number when sender and target share a domain, and 0 otherwise; `si_uid`
is always 0; `si_code` is `SI_USER` for `kill`, `SI_TKILL` for `tgkill`
and `tkill`, and `SI_KERNEL` for the host and the kernel's own signals.

Alternatives:

- **Post directly into the target's record from the sender's CPU.**
  Rejected: the target may run on another CPU or sit in the scheduler,
  whose state is the hotspot `sched.rs`; the host already has
  `with_live` and `take_cell` for exactly this, and the round trip
  stays well under a millisecond (`signal.rtt_us`).
- **Refuse signals to suspended cells.** Rejected: `kill` would then
  tell a sender whether its target is suspended, and a supervisor's
  `SIGTERM` would be lost across an idle suspend (design of
  `park-idle-cells`).

## D9. Signals from the host

- `rhizo kill --signal NAME|NUMBER <id>` sends one signal to the cell;
  with `--tree`, to every live cell of its subtree (each target gets
  `SI_KERNEL`, `si_pid` 0). Without `--signal`, `rhizo kill` is what it
  is today.
- `rhizo attach <id>` turns Ctrl-C into `SIGINT` and Ctrl-\ into
  `SIGQUIT` for the attached cell's **process group**, and **Ctrl-]**
  detaches, as `telnet` and `virsh console` do (decided by the
  coordinator: one way to detach, no double Ctrl-C). Until
  `add-cell-processes`, a cell's process group is the cell alone;
  that change gives groups their members (its design D9). `rhizo
  attach --help` and the banner `attach` prints name both keys.
  `attach` reads the terminal in raw mode only while attached and
  restores it on every exit.
- **Protocol** (version 10, reserved by the coordinator; see As
  built): the `kill` frame gains one more byte, `Request::Signal`: the
  signal number (1 to 64) in its low seven bits, and bit 7 set to send
  it to the cell's process group instead of the cell (what `attach`
  sends); a frame without it decodes as today (`Request::Kill`,
  `Request::KillTree`, the kernel's kill). `Message::Ended` gains an
  optional trailing byte, the number of the signal that ended the
  cell. `encode_as(9, ..)` of a `kill` with a signal returns
  `Error::Version`; a version-9 `ended` never carries one. The kernel
  refuses signal 0 and numbers above 64 (`Error::Invalid`).
- The audit log records every host signal (`rhizo audit`), as it
  records kills.

## D10. Where the change touches shared code

New files hold everything: `crates/rhizo-cell/src/signals.rs` (state),
`crates/rhizo-abi/src/signals.rs` (calls, frames, `rt_sigreturn`),
`kernel/src/cell/signals.rs` (notices, posting, delivery, the return
page). Elsewhere, only these hooks, each one line unless stated:

Hotspots:

- **H1, `kernel/src/cell/host.rs`, `Host::collect`**, after the
  `ASKED` test:
  `if signals::NOTICES.load(Ordering::Relaxed) { self.serve_notices(); }`
- `kernel/src/cell/live.rs`: none. `Live::expire_timers` already calls
  `Threads::expire_timers`, which now also expires the timer of a
  template's copy (a template keeps no time, spec `fork`).
- `kernel/src/cell/sched.rs`: none. The timer is in `Threads::wake_at`
  (D2), which `file` already calls.

Other shared files (not hotspots, named so the coordinator can order
them):

- `kernel/src/cell/slice.rs`, `run_slice`: after
  `if !live.cell.threads.next(now) { .. }`, the slice-start test of D4
  (one `if` calling `signals::at_slice`, which gives the cell back when
  only an ignored timer was due); in `Trap::Interrupt`, the same test
  before `continue`; a new arm `Outcome::Signal => { signals::deliver(&mut live, fp_mine); continue; }`
  after `Outcome::Resume => continue`; in the last `Trap::Fault` arm,
  `signals::fault(&mut live, &fault)` before the report, which ends the
  cell only when no handler takes the fault.
- `kernel/src/cell/gang.rs`: the same three places of the gang loop.
- `kernel/src/cell.rs`: `Ending::Signal(u8)`; `mod signals;`.
- `kernel/src/cell/handles.rs`: `Ending::Signal` mapped to the
  observers' last word with its number.
- `crates/rhizo-cell/src/lib.rs`: the `signals` field of `Cell`.
- `crates/rhizo-cell/src/threads.rs`: `alarm`, in `wake_at`, `next`,
  `expire_timers`.
- `crates/rhizo-abi/src/lib.rs`: dispatch lines, `Outcome::Signal`, and
  `RtSigaction`/`RtSigprocmask`/`Sigaltstack` now calling the new module
  instead of zeroing.
- `crates/rhizo-cap/src/grants.rs`: `Rights::SIGNAL` and `TO_CELL`.
- `crates/rhizo-snapshot`: version 22 (D11).
- `crates/rhizo-fs/src/codec.rs`: the record of a cell handle's
  descriptor (D11).
- `crates/rhizo-control/src/lib.rs`: the two trailing bytes (D9).

## D11. Snapshots, copies and resume (format version 22)

Version 22 adds one section, `signals`, between the handles and the tree
(which stays last): empty for a cell without a signal record, else

- the timer as **time left** (as deadlines become time left,
  `crates/rhizo-snapshot/src/lib.rs`) and its interval;
- the actions that are not the default, named by a set;
- each thread's entry (mask, pending, alternate stack, the saved mask
  and the blocking call's record), named by thread;
- the pending set, the information of the standard signals pending on
  the cell or a thread, and the queued real-time signals in order.

It is a section, not a flag byte after each thread's record as first
drafted: thread records have a fixed size and are read in place, and
every resume finds its threads by it. A cell without signal state costs
the section's length, zero.

The host-held pending set of a suspended cell (D8) goes into its
snapshot when it is saved, alone or in a bundle: each signal is posted
into the record as at a resume, and leaves the host's set, so the file
and a later resume of the cell each deliver it once. A resume or a load
wakes the threads those signals interrupt. The bytes a save adds are
asked for exactly and before the signals leave the host's set: without
memory for them the save is refused, the snapshot is as it was and the
signals are still held.

A descriptor of a cell handle opened with `O_PATH` (D8) is a record of
the files section: its label, no authority. It comes back as what it
was, and `pidfd_send_signal` finds the handle the cell then holds under
that label, or answers `ESRCH`.

The upgrade step from the version before it (21) adds an empty section
(no signal state). A version-21 file holds no such descriptor: saving
one was refused.

Decoding reads bytes an attacker may have written. It checks every count
against the bytes left before it allocates, and refuses:

- a handler, restorer or alternate stack outside the lower half, an
  unknown `SA_*` flag, and on x86_64 a handler without `SA_RESTORER`
  (which D5 refuses in `rt_sigaction`);
- an action on `SIGKILL` or `SIGSTOP`, and any mask that blocks them;
- a real-time number among the pending standard signals, or a queued
  signal outside 32 to 64; a queue past 64;
- an entry of a thread the snapshot does not have, or two of one, and a
  queued signal for a thread it does not have;
- a section of any other length than its contents take, or written
  otherwise than this code writes it.

The record a resumed cell gets back, with the marks below, is made before
the resume changes anything, and without memory for it the resume is
refused; a copy without memory for them is refused as any copy is. The
record counts in the cell's memory again whatever the limit, which may be
lower than when the cell was suspended: past it the cell keeps what it
has and takes nothing more, and what it gives back later is what was
counted. A cell resumed in place takes over the count it was suspended
with (change `count-restored-cells`), so only what the marks and the
signals recorded meanwhile add is counted then.

What decoding does not check is where a sleep writes its time left and
`rt_sigtimedwait` its `siginfo_t`, and whether a thread waits in the call
its entry names. The addresses are written as the cell's own calls write,
through its page tables: one of the kernel's gets nothing. An entry that
contradicts its thread can end a call the thread did not make, in that
cell only.

A sender's number names a cell in the domain where it was sent. A cell
that comes to another domain, loaded from bytes or moved there, live or
suspended, has new numbers there, and an old one may be the number of
another cell, its own child among them. So its own number in its signals
becomes the one it has now, and so do those of the members of the bundle
it is loaded from; any other becomes 0, as a sender of another domain is
shown. The members of a bundle do not run before all have their numbers.
A plain suspend and resume keeps all.

A thread that waited on descriptors (`poll`, and `pause` on AArch64,
which is a `ppoll`) and is woken makes its call again at its next turn,
whether what woke it satisfies the call or not. So do the threads of a
restored cell and of a copy. A signal that comes before the thread does,
such as an alarm due during the suspension, must still end the call:
otherwise its handler runs first, the call is then made and waits for a
signal that has already come. The thread's wait says so by itself
(`Wait::Again`, change `bound-long-calls`): a handler it enters before it
makes the call ends that call with `EINTR` past it, or leaves it to be
made again where `SA_RESTART` says so, as if the thread still waited.
Marking the threads in the signal state instead cost each wake-up about
425 instructions (#589).
A thread the disk answered is told apart (`Wait::Answered`): no signal
ends its call. Entering the kernel ends the state, which a cell of one
thread without signal state does not note; installing a handler does. In
a snapshot, such a thread of a cell with signal state waits on
descriptors. Files written before may say in the thread's entry that a
call is to be made again (kind 4): nothing reads it any more.

What copies keep:

- Suspend and resume, snapshot files, `rhizo save` and `load`:
  everything, the timer as time left.
- Native fork and template copies: the actions, masks, alternate
  stacks, waits and timer; the timer of a template copy is due at once,
  as its other deadlines are. The signals sent and not yet delivered,
  pending or queued, stay with the source, and so does their
  information, which names a sender in the source's domain: each signal
  went to one cell, not to its copies, and is delivered once. (`fork`
  empties the pending set on Linux too.) A template saved to a file
  leaves them out as well: what is loaded from it is a copy.

`Signals::keep_for_copy` and the encoder name every field of the record,
so that a field added later does not compile until both say what becomes
of it.
- The AArch64 return page is mapped again, never recorded.

The version number is the coordinator's. This change was first given 20,
then 19 and 20 went to `diff-save` and `add-volumes`, and 21 to
`keep-datagram-peer`; only the pull request of task 4.1 writes 22. If
another number lands first, the step follows it, and nothing else in
this design changes.

## D12. Performance

- The return path of a system call gets no new instruction (D4):
  `cell.syscall_ns`, `density.syscall_p50_ns` and every instruction
  count of the `qemu-virt-icount` gate stay within their thresholds; a
  pull request of this change that moves one is wrong.
- A cell without a signal record costs nothing more to switch, copy,
  suspend or resume (one `None`; the length of an empty section in a
  snapshot).
- New metrics, robust cell figures of the `bench-cell` kernel, gated
  like their neighbours once they have a baseline:
  - `signal.raise_us`: `raise(SIGUSR1)` with a handler, to the
    handler's return through `rt_sigreturn`, per signal.
  - `signal.rtt_us`: two cells, each holding a `signal` handle on the
    other, ping-pong `SIGUSR1` through their handlers, per round trip.
  - `signal.alarm_late_us`: how late `SIGALRM` arrives after
    `setitimer` of 1 ms, median of 100.

## D13. Isolation and hostile tests

- `signals_stay_in_the_domain`: two domains with identical numbers; a
  cell of each sends every signal to every number from 1 to 1000. Only
  itself and its descendants receive; everything else is `ESRCH`; no
  cell of the other domain sees anything (counted by handlers that
  record).
- `signal_right_grants_only_signals`: a grant with `signal` alone lets
  its holder signal the target (`SIGKILL` included) and nothing else
  (no input, no observe, no suspend); revoked, it refuses with `EACCES`;
  a grant above the target's exposure ceiling is refused.
- `forged_sigreturn`: `rt_sigreturn` on 20 000 frames from a fixed-seed
  generator (kernel addresses in `pc` and `sp`, privileged `pstate` and
  `rflags` bits, foreign `cs`/`ss`, bad FP magic, sizes and `MXCSR`
  bits, misaligned and unmapped frames), next to another cell: the cell
  only ever runs at EL0 or ring 3 with its own selectors, ends with
  `SIGSEGV` on each bad frame, the neighbour runs undisturbed, and
  every frame comes back.
- `signal_frame_nowhere`: handlers with the stack and the alternate
  stack unmapped, read-only, in the kernel half and past the memory
  limit: the cell ends with `SIGSEGV`, nothing else changes.
- `signal_storm`: a parent sends 100 000 standard and real-time signals
  to a child that blocks them all: standard ones coalesce, real-time
  ones stop at 64 with `EAGAIN`, the notice table never exceeds its
  bound, and the kernel memory the child holds stays within its limit.
- `siginfo_hides_the_sender`: a signal through a grant across domains
  reads `si_pid` 0 and `si_uid` 0.
- The random-calls test (spec `isolation`, hostile calls) runs with
  handlers installed for every catchable signal.

`docs/security.md` gets a section on notices: the authority rule of
D1, what `rt_sigreturn` loads (D5), the bounds of D8, and the timing a
signal can carry between cells that may already signal each other
(listed, as the other timing channels).

## D14. Testing on both architectures

- Host tests in `rhizo-abi` (`cargo test -p rhizo-abi signals`): masks,
  coalescing, queueing, thread choice, frames built and read back for
  both architectures (byte layouts checked against Linux's uapi
  offsets, written out in the tests), `rt_sigreturn` sanitising, and a
  property test: any frame the builder writes, `rt_sigreturn` loads
  back to the same registers.
- Host tests in `rhizo-snapshot` (`version_21_file_upgrades`, a
  recorded version-21 file; signal state round trip, forged sections).
- In-kernel tests in `kernel/src/tests/signals.rs` (new area file):
  `raise_runs_the_handler`, `sigaltstack_handler`, `sa_restart_read`,
  `eintr_nanosleep`, `sigsuspend_and_pending`, `sigtimedwait`,
  `alarm_and_itimer`, `fault_to_handler` (`SIGSEGV` with `si_addr`,
  `SIGILL`, `SIGFPE` on x86_64), `sigpipe_default_ends`,
  `signal_between_cells`, `signal_state_across_suspend` (pending signal,
  handlers, timer time left), and the hostile tests of D13; on 1 and 4
  CPUs (`ktest-smp`, gangs).
- C programs in `cells/c/` (`signals.c`) checked natively on Linux
  through `cells/expected.rs`, and CPython's `signal` module
  (`signal.alarm`, `signal.setitimer`, `faulthandler`) in the CPython
  test cell.

## Decided by the coordinator

1. **Snapshot versions**: 22 is this change's, one step from the
   version before it (21, `keep-datagram-peer`) (D11).
2. **Ctrl-C in `rhizo attach`** sends `SIGINT` to the attached cell's
   process group, and Ctrl-] detaches; there is one way to detach, no
   double Ctrl-C (D9).
3. **`SIGCHLD`** is raised only for process children
   (`add-cell-processes` D7), never for children made through the
   kernel endpoint, whose end their handle reports.
4. **Order**: `add-cell-processes` waits for phases 1 and 2 of this
   change; hook H1 lands before H2, in separate pull requests.

## As built

Phase 1 (tasks 1.1 to 1.4):

- `rt_sigaction` refuses a handler or restorer at or above `USER_END`
  with `EFAULT`. It checks this when the action is set rather than at
  delivery, so a frame is never built toward the kernel half or the
  AArch64 return page (D5).
- The `siginfo` of pending standard signals is kept once per cell
  (`infos`). A signal pending on one thread shares that record, as Linux
  coalesces a standard signal already pending.
- `kill`, `tgkill` and `tkill` reach only the caller's own cell and
  threads in phase 1. Any other number is `ESRCH` until task 2.4 adds
  signals between cells.
- `Outcome::Signal` is returned when a call made a signal deliverable.
  The kernel resumes the cell on it like `Resume` until task 2.1 adds
  delivery and wires `rt_sigreturn` to `frame::restore`.

Task 2.1:

- The AArch64 return page is filled at the first delivery that needs it,
  not at boot, and is mapped into a cell when the cell first enters a
  handler without `SA_RESTORER`, not at its `rt_sigaction` (D5). A cell
  that installs handlers but never receives a signal, such as CPython's
  template, gets no page, so its snapshot and copies are unchanged.
  Snapshot capture skips the page and a resumed cell maps it again at
  its next delivery. A native fork shares it as it shares any other
  page. The frame is kept like a page-cache frame, so no cell's memory
  quota pays for it.
- The random-calls test cell (`cells/src/bin/fuzz.rs`) no longer makes
  the calls that send signals, wait for them, or return from a handler.
  Signals are now delivered, and a signal with its default action ends
  the cell. That test cell already skips calls that would end it. Task
  2.5 adds a random-calls test with handlers installed.

Task 2.2:

- x86_64 sets `CR0.AM` on every CPU, as Linux does, so cell code that
  sets `EFLAGS.AC` gets `#AC` and then `SIGBUS` for an access off its
  alignment. QEMU's TCG never checks alignment, so the test program
  checks `SIGBUS` on x86_64 only when the CPU raised `#AC` (with KVM). On
  AArch64 it uses an exclusive load across a 16-byte boundary, which
  faults on every CPU, `FEAT_LSE2` included.
- The x86_64 `#BP` gate is open to ring 3, as on Linux. Before this,
  `int3` in cell code raised `#GP` and so `SIGSEGV`; now it raises
  `SIGTRAP`.
- A fault on a CPU of a gang enters its handler under the cell lock, then
  the thread's turn starts again so its FP/SIMD state is loaded, as after
  a delivery at its turn.
- The CPython test cell has no `ctypes`, so the `faulthandler` check
  reads address 0 with `faulthandler._read_null()`. The cell ends with
  `Ending::Signal(11)`: `faulthandler` restores the default action and
  raises the signal again.

Task 2.3:

- A signal sent to the cell ends another thread's wait only when the
  sender blocks it. Otherwise the sender takes it, as D4 chooses the
  current thread first. A signal sent to a thread ends that thread's wait.
- With `SA_RESTART`, these calls are made again: `read`, `readv`, `write`,
  `writev`, `pread64`, `pwrite64`, `recvfrom`, `recvmsg`, `sendto`,
  `sendmsg`, `accept` and `accept4`. Every other call waiting on
  descriptors returns `EINTR`, `connect` included.
- `ppoll`, `pselect6`, `epoll_pwait`, `rt_sigsuspend` and
  `rt_sigtimedwait` return `EINTR` at once, without polling, when a
  handled signal they unblock is already pending.
- A sleep with no deadline (`Wait::Sleep(u64::MAX)`) reports none to the
  scheduler. Instantiating a template does not end it, unlike a sleep
  with a deadline.
- When a thread runs again, the wait it was in is over. Its saved mask
  comes back then, unless a handler's frame took it.
- The test program checks `si_pid` rather than `si_code` for a signal
  sent with `pthread_kill`. The Linux host that checks it reported
  `SI_USER`, where Rhizo gives `SI_TKILL`.

Task 2.4 (decided by the coordinator):

- Three stacked pull requests:
  1. hook H1;
  2. signals between cells by number: resolution, the notice table,
     posting, suspended targets and `siginfo_t`;
  3. `pidfd_send_signal`, with `signal_through_a_grant`. Task 2.4 is
     ticked in the third.
- A signal-only handle has no observe or input channel to open, so its
  descriptor is `open(entry, O_PATH)`. `read` and `write` on it return
  `EBADF`, and `pidfd_send_signal` works on it. A fork shares it in memory as any
  descriptor. Until task 4.1 no snapshot recorded it, and saving or
  suspending a cell that held one was refused; 4.1 adds its record to
  the files section and removes the refusal.
- `SIGKILL` to a suspended cell waits like the other standard signals
  (see D8, 4).
- The host takes a live target out of the scheduler for each notice
  (`take_cell`) and files it again, runnable if a thread of it can run
  now: a thread the signal woke, or one already running.
- Hook H1 is not in `Host::collect`. There, its one test cost x86_64's
  FP switch 5 instructions (`cell.switch_fp_insns`, past the 2% gate, as
  main had drifted +1.8% already). A sender of notices raises `ASKED`
  too, as a request on a kernel endpoint does, and
  `Host::serve_requests`, already cold, looks at `NOTICES` first. The
  host's loop tests one flag, `host.rs` is untouched, and the boot CPU
  looks before it waits as for requests. Every instruction count is
  main's.
- The notice table is a `Global` of its own. Senders take it under the
  sockets' lock; the host takes it alone.
- `tgkill` to another cell names a thread of that cell. The sender cannot
  see that cell's threads, so a signal for a thread it does not have is
  dropped when the host posts it, not refused with `ESRCH`. A real-time
  signal past the target's own queue is dropped the same way.
- A suspended target holds one standard signal per thread named and
  signal, as the notice table coalesces them: a `tgkill` to one thread
  is kept beside the same signal for another thread or for the cell.
  Those naming a thread are at most 64 per target (D8, 4).
- What one domain can see of another through the notice table: nothing
  through its room, since each sending domain has its own 1024. Within
  a target's 64 directed notices, a sender with a handle on the target
  can fill them, and another sender to that target then gets `EAGAIN`
  until the next pass. Only senders the target's owner gave the signal
  right to, or its ancestors, can do that.
- A notice filed for a cell that is then resumed names the identifier
  the resume replaces. Where the tree gives the cell its new identifier,
  the notices waiting for the old one are renamed (`Notices::retarget`),
  and back again if the restore fails. The rename runs under the
  sockets' lock, and a sender finds its target and files the notice
  under that lock in one system call. So no notice for the old
  identifier can arrive after the rename, and none is lost.
  Real-time signals to a suspended target are dropped although `kill`
  returned 0, as the sender cannot tell a suspended cell from a running
  one (D8, the rejected refusal), and the host's pending set has no
  queue for them.
- `kill(-N)` for another cell's number reaches that cell, its process
  group being the cell alone. `kill(-1)` is `ESRCH`.
- A signal held for a suspended cell runs its handler at the resume:
  `signal_to_suspended_cell`. Until task 4.1 a resumed cell had no
  signal record and the signal took its default action.
- The `O_PATH` descriptor holds the label it was opened under, not the
  grant. `pidfd_send_signal` finds the caller's cell handle under that
  label when it is called:
  - `EPERM` if that handle lacks the signal right;
  - `ESRCH` once the caller holds none under that label (revoked, or
    its entry unlinked).
  Grant slots are reused, so a grant number kept in a descriptor could
  later name another cell; a label cannot. A fork's copy holds a handle
  derived from its source's under the same label, so the descriptor it
  shares works in the copy too.
- Opening a `/run/rhizo/cell/` entry with `O_PATH` needs no right, as on
  Linux. `pidfd_send_signal` checks the right. Any other `/run/rhizo`
  entry opened with `O_PATH` gives `ENXIO`, as before. The descriptor's
  object counts as one file block against the cell's memory, as an event
  counter's does.
- Freezing into a template keeps the descriptor in memory, as a fork
  does.
- The spec scenario "Signal right alone" asks that the right not give
  input or observation. `signal_through_a_grant` checks both. Asking to
  suspend the target through the kernel endpoint is checked by 2.5's
  `signal_right_grants_only_signals`.

Task 2.5:

- `signal_right_grants_only_signals` finds a revoked handle refusing
  with `ESRCH`, not the `EACCES` of D13: the descriptor names a label,
  and once the caller holds no handle under it, `pidfd_send_signal`
  answers as `kill` does for a cell it may not reach (task 2.4 above).
  The suspend and the end it is refused are asked through the tree as
  the holder (`Actor::Cell`), as every request of a cell reaches it. The
  kernel endpoint has no request to suspend.
- `signals_stay_in_the_domain` sends to the sweeper itself and to its
  descendant only the signals a cell may catch, so that both keep
  running and record what arrives. Every other number gets every signal
  from 1 to 64, `SIGKILL` included.
- `forged_sigreturn` forges each frame in a copy of one cell made by a
  host fork, because a refused frame ends its cell. The copy reads its
  seed from a file, forges inside a handler, and returns through glibc.
  Frames at an address of its choosing (misaligned, unmapped, in the
  kernel half) are returned to with a raw `rt_sigreturn` from that
  `sp`. A frame the kernel loads must come back with privilege,
  interrupt and selector bits left out, and with `SIGKILL` and `SIGSTOP`
  unblocked. A refused one ends the copy with `SIGSEGV`.
  - The forgeries follow each architecture's frame. AArch64 has no
    selectors and its FP state lives in the frame's records, so it is
    forged as a wrong magic or size, reserved `FPSR` or `FPCR` bits, or
    an unknown record. x86_64's FXSAVE area has a fixed size, so its FP
    state is forged as reserved `MXCSR` bits or an area out of reach.
- `signal_frame_nowhere` points the handler's stack at a place with no
  room for a frame, through `sp` itself (moved there for one `kill`)
  or through `sigaltstack`. "Past the memory limit" is stack the kernel
  would grow on demand once the cell holds every page its limit allows.
  An alternate stack in the kernel half is refused by `sigaltstack`
  itself with `EFAULT`, before any signal, so no frame is ever built
  there.
- A cell at EL0 cannot read most of `PSTATE`, so what AArch64 loads of
  a forged one is checked on the host:
  `frames_load_only_the_pstate_bits_of_a_cell` sets each of its 64 bits
  in turn and finds only `NZCV` and `SSBS` loaded. `forged_sigreturn`
  shows the same frames come back in the kernel.
- `signal_storm` cannot count how many real-time signals the sender gets
  0 for. Notices wait up to 64 per target until the host posts them,
  and the host drops those past the child's queue (task 2.4 above), so
  the count depends on how often the host passes. The test checks what
  is fixed: the sends and refusals add up, at least one is `EAGAIN`,
  the child finds each of the 29 standard signals it may block once,
  those whose action ignores them too (kept while blocked, as on
  Linux), and exactly 64 real-time ones, and its kernel memory stays within its limit.
- The random-calls test with handlers is the fuzzer's `handlers` mode
  (`syscall_fuzzer_with_handlers`). It sends signals with the calls
  that do so, but `SIGKILL` and `SIGSTOP` are made `SIGUSR1`, and it
  leaves out `rt_sigaction`, which could take a handler away. Every
  other such call is aimed at the fuzzer itself: on x86_64 none of the
  random targets the seed gives named it, so no handler ran.
- The storm's child finds all 29 standard signals a cell may block.
  Linux gives 28 for the same program: there a stop signal sent after
  `SIGCONT` discards the pending `SIGCONT`, and one `SIGCONT` discards
  the pending stop signals. No cell is ever stopped here, so neither
  discards the other.
- The timer's calls are in `crates/rhizo-abi/src/signals/timer.rs`. A
  timer is posted as `SIGALRM` with `si_code` `SI_KERNEL` when the
  thread's turn starts, before what it can take is delivered; one with
  an interval is armed again past now, periods missed skipped as
  Linux's timer forwarding does. `getitimer` truncates to microseconds
  and shows 1 µs left on a running timer that is due, as Linux does;
  `setitimer` with a null setting stops the timer, as Linux takes it.
  Arming returns `Outcome::Signal`, so the CPUs of a cell whose threads
  run on several look at the turn start for the timer too.
- A due timer is the one thing that gives a turn to a thread that
  waits (`Threads::next` counts it). At such a turn `run_slice` fires
  the timer alone and runs a thread it woke; if it woke none (the
  signal ignored, or blocked by every thread), the cell is filed again
  with its next deadline, its code not run, so a timer every
  microsecond costs what a loop of 1 ns sleeps does. A cell whose
  threads run on several CPUs fires it under the cell lock where a CPU
  chooses a thread and finds none, then chooses once more.
- The CPython cell's files gain `cells/python/alarm_demo.py`, which
  CPython's test runs: the standard library is packed from what the
  scripts import, and none imported `signal` before.
- `alarm_and_itimer` holds the medians of 5 pauses and of 9 busy loops
  to the spec's bounds, and fails on any one timer that is early: on a
  loaded host the virtual CPU stops while its clock runs, and single
  tries came late (38 ms for a 20 ms timer once on x86_64 TCG).

Task 3.2 (control protocol version 10, reserved by the coordinator):

- The protocol is version 10, with version 9 as the one before. A
  signal from the host is `Request::Signal { cell, sig, group, tree }`,
  sent as the `kill` frame with one more byte. Its reply is
  `Body::Signaled { sent, pending }`: the cells the signal was posted
  to, and the suspended ones that hold it until they are resumed.
- `unwatch` (version 9) is now in both versions the host speaks, so the
  relay always sends it. Its branch for an older kernel is gone, with
  the test of that branch.
- The host posts its signal as `Host::signal` (`kernel/src/cell/signals.rs`),
  which a cell's notice would go through when the host takes it from
  the table. The bounds are the same. Standard signals coalesce in a
  live cell's pending bits and take no memory. Real-time ones are queued,
  at most 64 (`RT_QUEUED_MAX`), each record (`Signals::QUEUED_BYTES`, 24
  bytes) counted with the cell's kernel memory as it is queued: a full
  queue is 1.5 KiB, so the first fill can count one frame more, never
  two, and a flood past it counts nothing. A record the cell's limit or
  the kernel's memory cannot hold is not queued (`EAGAIN` for a cell's
  own call), and the signal is dropped. A suspended cell's held set
  keeps at most 31 standard signals and drops real-time ones. A
  real-time signal to a suspended cell is in neither list of the reply,
  as it would be dropped for a cell's own.
- `SIGKILL` needs no record: `post_notice` ends a live target as soon as
  the notice is posted, before anything is allocated for it, so it gets
  through to a cell at its limit or with no record of signals. This
  holds for every notice, a `SIGKILL` from another cell (`kill`,
  `pidfd_send_signal`) as well as the host's.
  `SIGKILL` to a suspended cell ends it in the control kernel at once,
  as `rhizo kill` does.
- A cell loaded and never resumed has no kernel number to hold a signal
  under: it takes `SIGKILL`, which ends it, and any other signal is
  refused with the reason (resume it first). It is never in a subtree,
  as it joins the tree when it is resumed.
- `--tree` takes the subtree once from the tree and goes through the
  table once against it. Finding a host cell by its number is a binary
  search of the table, which is kept in the order of the numbers. The
  walk still holds the boot CPU for its whole length, as `kill --tree`
  does (change `tree-in-parts`).
- The group bit is read, and until `add-cell-processes` it names the
  cell alone.
- The `ended` that observers' handles read carries no signal byte: what
  cells read is unchanged. The host's watchers get it.
- Each signal from the host is recorded under the audit kind
  `signaled` (34). For one cell, the record holds which signal, which
  cell, and whether it was sent, held or dropped. For `--tree`, one
  record per request holds the signal, the root, and how many cells it
  was sent to, held by or dropped for. A tree of any size cannot push
  other records, denials among them, out of the 64 KiB ring. Records of
  that kind fold as denials do, but only when the detail is the same:
  a flood of one signal is one record and a count, and different
  signals stay apart.
- The control kernel embeds `peers` (a test-only C cell elsewhere), so
  that the `control` step can signal a cell that has a handler.
- The cells that write the protocol's frames by hand (`asker`,
  `rhizo_mod.h`, `rhizo_module.py`) write version 10, as the kernel
  endpoint takes only the current version.
- `rhizo attach` reads the keys only when its standard input is a
  terminal (`cli/src/attach.rs`).
  - It clears `ICANON`, `ECHO` and `ISIG`, so Ctrl-C, Ctrl-\ and Ctrl-]
    arrive as bytes, and output is printed as before.
  - Ctrl-Z, like any key other than those three, does nothing: `rhizo
    attach` is never stopped by the terminal.
  - One thread reads the keys and never waits for the server. It hands
    each signal to a second thread through a queue of 8, and a key past
    a full queue is dropped with a line. The second thread sends the
    signals (`Request::Signal` with the group bit), each on a connection
    of its own. So a server or kernel that does not answer stops no
    later key, and Ctrl-] still detaches.
  - Ctrl-] puts the terminal back and exits, leaving the cell running.
  - The terminal is put back when `attach` returns, when it panics (a
    panic hook, since release builds abort), and when `rhizo` is ended
    by `SIGTERM`, `SIGHUP`, `SIGINT` or `SIGQUIT` (a handler that puts
    it back, then ends `rhizo` by the same signal). It is not put back
    after `SIGKILL`, which nothing can catch.
  - The end names the signal: `killed by signal 2 (SIGINT)`.

Phase 4 (task 4.1):

- The signals section is `crates/rhizo-snapshot/src/signals.rs`, whose
  head documents its bytes. A cell with a record costs 48 bytes and what
  it uses: 32 per action, 64 per thread entry, 16 per pending standard
  signal, 24 per queued one.
- Information kept of a standard signal that is no longer pending is not
  written: it is read only when the signal is pending again, which
  writes it first.
- The `SA_*` values a record may hold moved from `rhizo-abi` to
  `rhizo_cell::signals`, next to the record, for the decoder to check
  them against.
- `Host::record_signals` moves the held signals into the snapshot, at
  the three places the host saves one: `save`, a tracked or diff save,
  and a bundle. A signal sent after the save is held as before.
- `restore` counts the record in the cell's memory and wakes the threads
  its pending signals interrupt (`Abi::wake`), whichever way the cell
  comes back; nothing else had looked at a signal posted into a file.
- `Host::child_of`, which makes every fork and template copy, and
  `Host::template_snapshot` drop the undelivered signals of the copy
  (`Signals::keep_for_copy`); until then a copy ran its source's. A
  copy's record is now counted in its memory, as a restored one is.
- `signal_state_across_suspend` found that a cell suspended in `pause`
  past its alarm waited for ever once resumed. The same race in a live
  cell was #589, and one state of the thread serves both (D11).
