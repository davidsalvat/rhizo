# Proposal

## Why

A cell accepts `rt_sigaction` and `rt_sigprocmask` but never delivers a
signal: the first only zeroes the old action, the second the old mask.
So a cell has no Ctrl-C, no `SIGALRM`, no `SIGPIPE`, no `SIGSEGV`
handler (CPython's `faulthandler`, Rust's stack-overflow guard), and no
`SIGCHLD`. Processes (`add-cell-processes`, which builds on this change)
need all of them: `bash` waits for its children through `SIGCHLD`,
`timeout` and `subprocess` end children with `SIGTERM` and `SIGKILL`,
and an operator interrupts a command with Ctrl-C.

Rhizo does not copy Linux's model of signals sent by user identity to
any process. It reinterprets signals natively: **a signal is a notice
from the kernel to a cell.** The kernel raises some itself (faults,
timers, a closed pipe, a child's end), the host raises some (Ctrl-C from
`rhizo attach`, `rhizo kill --signal`), and a cell raises one in another
cell only through a handle that carries the new `signal` right, or in
its own descendants, over which authority already flows down. A signal
never crosses a domain without a grant, and never says anything of
another domain.

## What Changes

- **Delivery to handlers** on AArch64 and x86_64: a signal frame on the
  cell's stack (or its alternate stack) with Linux's layout
  (`siginfo_t`, `ucontext_t`, the FP/SIMD state), and `rt_sigreturn`,
  which loads only what a cell may set. On AArch64, a kernel page at
  `USER_END` holds the return instructions for handlers installed
  without `SA_RESTORER` (glibc's), as Linux's vDSO does.
- **Signal state is cell state**: dispositions, masks, pending signals,
  queued real-time signals, alternate stacks and the cell's timer, in a
  plain-data record of `rhizo-cell` that copies, suspends, resumes and
  snapshot files carry (format version 20). A cell that never touches
  signals has none and pays nothing.
- **Calls**: `rt_sigaction`, `rt_sigprocmask`, `rt_sigreturn`,
  `rt_sigpending`, `rt_sigsuspend`, `rt_sigtimedwait`, `sigaltstack`,
  `kill`, `tgkill`, `tkill`, `pidfd_send_signal` (on a
  `/run/rhizo/cell/<label>` descriptor), `setitimer` and `getitimer`
  (`ITIMER_REAL`), `alarm` and `pause` on x86_64, and the signal masks of
  `ppoll`, `pselect6` and `epoll_pwait`. Interrupted calls return `EINTR`
  or restart (`SA_RESTART`) as on Linux.
- **Signals the kernel raises**: `SIGSEGV`, `SIGBUS`, `SIGILL`, `SIGFPE`
  and `SIGTRAP` for faults the kernel does not resolve itself, `SIGPIPE`
  for writes on a pipe or stream socket without a reader (not with
  `MSG_NOSIGNAL`), `SIGALRM` for the timer.
- **Default actions**: end the cell (reported as killed by the signal),
  or ignore. No cell is ever stopped: the stop signals' default is to
  ignore them, and Rhizo's suspend is the native stop.
- **Between cells**: `kill` reaches the caller, its descendants, and
  cells on which it holds a handle with the new `signal` right (a flow
  to the cell, under the exposure check like `input`). Everything else
  is `ESRCH`, whatever exists in another domain.
- **From the host**: `rhizo kill --signal NAME [--tree] <id>`, and
  `rhizo attach` turning Ctrl-C into `SIGINT` for the attached cell's
  process group, with Ctrl-] to detach. The control protocol stays at version 6: the `kill` request
  gains an optional trailing signal byte, and `ended` an optional
  trailing byte naming the signal that ended the cell; a frame of
  version 5 cannot carry either (`Error::Version`).
- **Zero cost when unused**: the return to a cell after a system call
  tests nothing new. A pending signal is found when a call raises one
  (`Outcome::Signal`), at the start of a slice, at a timer interrupt and
  at a fault: paths that are already slow.
- **Tests**: host tests of the library (frames, masks, queueing,
  `rt_sigreturn` sanitising), in-kernel tests on both architectures,
  hostile tests (forged frames, signals across domains, storms), and the
  workload checks against Linux.
- **Benchmarks**: `signal.raise_us`, `signal.rtt_us`,
  `signal.alarm_late_us`; no existing metric, `cell.syscall_ns` and the
  instruction counts included, may get worse.

### Out of scope

- Processes, `SIGCHLD`, process groups and `wait4`
  (`add-cell-processes`, which reuses this change's delivery).
- Stopping and continuing cells by signal (`SIGSTOP`, `SIGTSTP`,
  `SIGTTIN`, `SIGTTOU`, `SIGCONT` are accepted and ignored by default;
  `SIGSTOP` cannot be caught, so it is ignored).
- `signalfd`, `timer_create` and POSIX per-process timers,
  `rt_sigqueueinfo`, `rt_tgsigqueueinfo`, `ITIMER_VIRTUAL` and
  `ITIMER_PROF` (`EINVAL`), core dumps, SVE state in frames.
- Terminals and their line discipline: Ctrl-C reaches a cell only from
  `rhizo attach`.

## Capabilities

### New Capabilities

None: signals extend `linux-abi`, `cells` and `isolation`.

### Modified Capabilities

- `linux-abi`: the signal calls, delivery, frames, interrupted calls,
  faults as signals.
- `cells`: signal state as cell state; how a cell ends by a signal.
- `cell-hierarchy`: the `signal` right of cell handles.
- `snapshots`: signal state (format version 20).
- `isolation`: signals within a domain and through grants only;
  `rt_sigreturn` loads only what a cell may set; bounded queues.
- `control-plane`: `rhizo kill --signal`, Ctrl-C in `rhizo attach`, the
  ending signal in `ended`.
- `benchmarks`: signal metrics.

## Impact

- `crates/rhizo-cell/src/signals.rs` (new): the signal state as plain
  data; one field in `Cell`, the timer in `Threads`.
- `crates/rhizo-abi/src/signals.rs` (new): the calls, the frames of both
  architectures, `rt_sigreturn`; `Outcome::Signal`.
- `crates/rhizo-snapshot`: format version 20 and the step from 19.
- `crates/rhizo-cap`: `Rights::SIGNAL`.
- `crates/rhizo-control`: the optional trailing bytes of `kill` and
  `ended` in version 6.
- `kernel/src/cell/signals.rs` (new): posting, the host's notices,
  delivery at slice start, interrupts and faults; the AArch64 return
  page. One-line hooks in `kernel/src/cell/host.rs` and in the
  non-hotspot files `slice.rs`, `gang.rs`, `fault.rs` (design D10).
- `cli/`: `rhizo kill --signal`, Ctrl-C in `rhizo attach`.
- `cells/`: test programs; `xtask/src/bench.rs`; `docs/security.md`.
- No new dependency.
