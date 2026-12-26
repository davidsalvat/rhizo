# Spec Delta

## ADDED Requirements

### Requirement: Signal actions and masks
The kernel SHALL implement `rt_sigaction`, `rt_sigprocmask`,
`rt_sigpending` and `sigaltstack` with Linux semantics for 64 signals:
an action per signal for the cell, a mask, a pending set and an
alternate stack per thread. Changing the action of `SIGKILL` or
`SIGSTOP` SHALL fail with `EINVAL`, and no mask SHALL block them. On
x86_64 an action with a handler and without `SA_RESTORER` SHALL fail with
`EINVAL`.

#### Scenario: Old action read back
- **WHEN** a cell installs a `SIGUSR1` handler with `SA_SIGINFO | SA_RESTART` and calls `rt_sigaction` again for `SIGUSR1`
- **THEN** the old action read back holds the same handler, flags and mask

#### Scenario: SIGKILL cannot be caught
- **WHEN** a cell installs a handler for `SIGKILL` and blocks it with `rt_sigprocmask`
- **THEN** `rt_sigaction` fails with `EINVAL` and `rt_sigpending` never shows `SIGKILL` blocked

### Requirement: Delivery to handlers
A pending, unblocked signal SHALL be delivered to one thread of the
cell before that thread's code runs again: its handler runs on a frame
on the thread's stack, or its alternate stack with `SA_ONSTACK`, with
Linux's `siginfo_t`, `ucontext_t` and FP/SIMD state, and `rt_sigreturn`
SHALL restore the registers, mask and alternate stack. A frame that
cannot be written SHALL end the cell with `SIGSEGV`.

#### Scenario: Handler and return
- **WHEN** a C program on each architecture installs a `SA_SIGINFO` handler for `SIGUSR1` that changes FP registers, raises `SIGUSR1` in the middle of an FP computation, and prints the computation's result and the handler's `si_signo` and `si_code`
- **THEN** it prints what it prints on Linux and exits with 0

#### Scenario: Alternate stack
- **WHEN** a thread sets an alternate stack and a `SA_ONSTACK` handler for `SIGSEGV`, then overflows its stack
- **THEN** the handler runs on the alternate stack and reads the faulting address in `si_addr`

### Requirement: The signal return page on AArch64
On AArch64, a handler installed without `SA_RESTORER` SHALL return
through a read-only executable kernel page at `USER_END` that only calls
`rt_sigreturn`, the same in every cell and never in a snapshot.

#### Scenario: glibc's handlers on AArch64
- **WHEN** a static glibc program on AArch64 installs a handler with `sigaction` and raises its signal
- **THEN** the handler returns through the return page and the program goes on after `raise`

### Requirement: Interrupted calls
A call waiting when a handled signal is delivered SHALL end as on Linux:
a call on descriptors SHALL be made again after the handler with
`SA_RESTART` where Linux restarts it, and return `EINTR` otherwise;
`nanosleep` and `clock_nanosleep` SHALL return `EINTR` with the
remaining time; futex waits SHALL return `EINTR`. A thread woken to make
its call on descriptors again SHALL be taken to wait in it until it does.

#### Scenario: Read restarted
- **WHEN** a thread blocks reading an empty pipe, another thread sends it `SIGUSR1` with a `SA_RESTART` handler, and then writes to the pipe
- **THEN** the handler runs once and the read returns the written bytes

#### Scenario: A signal after a wake-up in vain
- **WHEN** a thread waits in `pause` or `poll`, input it does not wait for wakes it, and a handled signal comes before its turn
- **THEN** the handler runs and the call returns `EINTR`

#### Scenario: Sleep interrupted
- **WHEN** a thread sleeps 10 s with `nanosleep` and receives a handled signal after 100 ms
- **THEN** `nanosleep` returns `EINTR` and the remaining time is between 9 and 10 s

### Requirement: Waiting for signals
`rt_sigsuspend`, `pause` (x86_64) and `rt_sigtimedwait` SHALL wait for
signals as on Linux, and `ppoll`, `pselect6` and `epoll_pwait` SHALL
apply their signal mask while they wait and put the thread's back after.

#### Scenario: sigtimedwait
- **WHEN** a thread blocks `SIGUSR2`, calls `rt_sigtimedwait` for it with a 1 s timeout, and another thread sends it after 100 ms
- **THEN** the call returns `SIGUSR2` with its `siginfo_t` and no handler runs

### Requirement: Signals sent by cells
`kill`, `tgkill` and `tkill` SHALL send a signal to the caller, to its
descendants, and to cells on which it holds a cell handle with the
signal right, named by their number in the caller's domain;
`pidfd_send_signal` SHALL send one through a descriptor of a
`/run/rhizo/cell/<label>` entry whose handle holds that right. Any other
target SHALL get `ESRCH`, or `EPERM` for a cell whose entry the caller
holds without the right.

#### Scenario: A child signalled by its parent
- **WHEN** a cell sends `SIGTERM` with `kill` to its child, whose handler prints `si_pid` and exits
- **THEN** the child prints its parent's number and exits, and `kill` returned 0

#### Scenario: Parent out of reach
- **WHEN** a child without a grant on its parent sends `kill` to its parent's number
- **THEN** it receives `ESRCH` and the parent receives nothing

### Requirement: Pending signals and their information
Standard signals SHALL coalesce while pending; real-time signals SHALL
be queued, at most 64 per cell, and refused past that with `EAGAIN`.
`siginfo_t` SHALL carry the sender's number only when the sender is in
the target's domain, and 0 otherwise.

#### Scenario: Coalesced
- **WHEN** a cell blocks `SIGUSR1`, receives it three times and unblocks it
- **THEN** its handler runs once

### Requirement: Faults as signals
The kernel SHALL raise `SIGSEGV`, `SIGBUS`, `SIGILL`, `SIGFPE` or
`SIGTRAP` on the faulting thread for a fault it does not resolve itself,
taking the default action when that signal is blocked or ignored.

#### Scenario: faulthandler
- **WHEN** CPython in a cell enables `faulthandler` and calls `ctypes.string_at(0)`
- **THEN** the traceback is printed on standard error and the cell ends killed by `SIGSEGV`

### Requirement: SIGPIPE
A write or send to a pipe or stream socket without a reader SHALL raise
`SIGPIPE` on the writing thread besides returning `EPIPE`, except with
`MSG_NOSIGNAL`; writes to `/run/rhizo` entries SHALL only return
`EPIPE`.

#### Scenario: Ignored SIGPIPE
- **WHEN** a cell ignores `SIGPIPE` and writes to a pipe whose reader closed
- **THEN** the write returns `EPIPE` and the cell goes on

### Requirement: The cell's timer
`setitimer` and `getitimer` with `ITIMER_REAL`, and `alarm` on x86_64,
SHALL arm the cell's timer, which raises `SIGALRM` when it expires and
re-arms with its interval; `ITIMER_VIRTUAL` and `ITIMER_PROF` SHALL fail
with `EINVAL`.

#### Scenario: Alarm in a sleeping cell
- **WHEN** a cell sets `setitimer(ITIMER_REAL)` to 50 ms with a handler and waits in `pause`
- **THEN** the handler runs between 50 and 60 ms later and `pause` returns `EINTR`

### Requirement: Default actions
A signal delivered with its default action SHALL end the cell, killed
by that signal, or be ignored, as Linux's default action for that
signal is to terminate or to ignore it; the signals whose Linux default
is to stop or to continue a process SHALL be ignored.

#### Scenario: Unhandled SIGTERM
- **WHEN** a cell without a handler receives `SIGTERM`
- **THEN** it ends, and its observers read that it was killed by signal 15

#### Scenario: SIGSTOP ignored
- **WHEN** a cell receives `SIGSTOP` and then `SIGCONT`
- **THEN** it keeps running throughout

### Requirement: Blocked signals that are ignored
A signal that is blocked SHALL stay pending although its action ignores
it (`SIG_IGN`, or a default action that ignores), as on Linux, for
`sigwait`, `sigtimedwait` and `signalfd` to take. It SHALL be dropped,
waking nothing, once no block holds it while it is still ignored, and
when an action that ignores it is set.

#### Scenario: A blocked SIGCHLD waits to be taken
- **WHEN** a cell blocks `SIGCHLD`, keeps its default action, and receives it
- **THEN** `sigtimedwait` for `SIGCHLD` returns it; had the cell unblocked it first, it would have been dropped and the wait would have timed out
