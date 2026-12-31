//! Calls that wait for signals or with a mask of their own, and the waits a
//! signal ends (change `add-signals`, design D3 and D6). All of it runs on
//! slow paths: a call that waits, or a signal sent to a thread that waits.

use super::{SA_RESTART, SIGSET, done, entry, read_u64};
use crate::{
    Arch, BLOCK, Context, EAGAIN, EFAULT, EINTR, EINVAL, Kernel, Outcome, Services, Sys, poll,
};
use rhizo_cell::Cell;
use rhizo_cell::signals::{self, Blocking, Info, SIG_DFL, Signals, UNBLOCKABLE};
use rhizo_cell::space::Frames;
use rhizo_cell::threads::{Thread, Wait};
use rhizo_hal::PhysicalMemory;
use rhizo_mm::paging::EntryFormat;

/// Thread `tid` runs: the call it waited in is over (design D6), and the
/// mask a call that waited with its own had saved comes back unless a
/// handler's frame took it.
pub(super) fn running(s: &mut Signals, tid: u32) {
    if let Some(t) = s.threads.iter_mut().find(|t| t.tid == tid) {
        t.blocking = Blocking::None;
        if let Some(mask) = t.saved.take() {
            t.mask = mask;
        }
    }
}

/// The calling thread sleeps until monotonic time `until` (`u64::MAX`:
/// until a signal), the call returning 0; a signal that ends the sleep
/// writes the time left at `remaining` (0: nowhere) and returns `EINTR`.
pub(crate) fn sleep<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    until: u64,
    remaining: u64,
) -> Outcome {
    cell.regs_mut().gpr[0] = 0;
    if cell.signals.is_some() {
        block(cell, cx, Blocking::Sleep { remaining }, until);
    }
    cell.threads.block(Wait::Sleep(until));
    Outcome::Block
}

/// Records why the calling thread waits (a cell without a signal record
/// has no handler: nothing ends its waits early). Without the memory for
/// its entry, the wait goes on as a plain one.
fn block<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    blocking: Blocking,
    until: u64,
) {
    let tid = cell.threads.current().tid;
    if let Ok(t) = entry(&mut cell.signals, cx, tid) {
        t.blocking = blocking;
    }
    cell.threads.block(Wait::Sleep(until));
}

/// `rt_sigsuspend(mask, sigsetsize)`, and `pause()` (`mask_at` 0): waits
/// with `mask` (the thread's own for `pause`) until a handler runs, then
/// returns `EINTR` with the thread's mask as it was.
pub(crate) fn suspend<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    mask_at: u64,
    size: u64,
) -> Outcome {
    if mask_at != 0 {
        if size != SIGSET {
            return done(cell, -EINVAL);
        }
        match read_u64(cx, mask_at).and_then(|set| take_mask(cell, cx, set)) {
            Ok(()) => {}
            Err(e) => return done(cell, e),
        }
    }
    cell.regs_mut().gpr[0] = (-EINTR) as u64;
    if deliverable_now(cell) {
        return Outcome::Signal;
    }
    block(cell, cx, Blocking::Suspend, u64::MAX);
    Outcome::Block
}

/// The calling thread's mask becomes `set` until its call ends, the one it
/// had saved to come back after (or in the frame of a handler that ends
/// the call).
fn take_mask<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    set: u64,
) -> Result<(), i64> {
    let tid = cell.threads.current().tid;
    let t = entry(&mut cell.signals, cx, tid)?;
    t.saved = Some(t.saved.unwrap_or(t.mask));
    t.mask = set & !UNBLOCKABLE;
    super::drop_ignored(cell, cx, tid);
    Ok(())
}

/// Whether the calling thread can take a signal now.
fn deliverable_now(cell: &Cell) -> bool {
    let tid = cell.threads.current().tid;
    cell.signals
        .as_deref()
        .is_some_and(|s| s.deliverable(tid).is_some())
}

/// The mask at `addr` (`size` bytes; null: none) that `ppoll`, `pselect6`
/// or `epoll_pwait` waits with (design D3). `Ok(Some(_))`: a signal it
/// unblocks is pending, and the call ends at once with `EINTR`.
fn wait_mask<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    size: u64,
) -> Result<Option<Outcome>, i64> {
    if addr == 0 {
        return Ok(None);
    }
    if size != SIGSET {
        return Err(-EINVAL);
    }
    let set = read_u64(cx, addr)?;
    take_mask(cell, cx, set)?;
    if deliverable_now(cell) {
        cell.regs_mut().gpr[0] = (-EINTR) as u64;
        return Ok(Some(Outcome::Signal));
    }
    Ok(None)
}

/// `call`, made with the mask at `addr` (`size` bytes; null: the thread's
/// own) while it waits: `ppoll` and `epoll_pwait` (design D3). Its result,
/// or `Err` with the outcome of a call a pending signal ends at once.
#[inline(never)]
pub(crate) fn masked<'c, F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'c, F, M, T, A, S>,
    addr: u64,
    size: u64,
    call: impl FnOnce(&mut Context<'c, F, M, T, A, S>) -> i64,
) -> Result<i64, Outcome> {
    match wait_mask(cell, cx, addr, size) {
        Err(e) => Ok(e),
        Ok(Some(interrupted)) => Err(interrupted),
        Ok(None) => {
            let r = call(cx);
            mask_back(cell, r);
            Ok(r)
        }
    }
}

/// `pselect6(nfds, readfds, writefds, exceptfds, timeout, sigmask)`, its
/// last argument the address of its mask and the mask's size; without
/// descriptors, a sleep. As [`masked`], or `Err` with the outcome of a
/// sleep.
#[inline(never)]
pub(crate) fn pselect6<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    a: [u64; 6],
) -> Result<i64, Outcome> {
    let (addr, size) = if a[5] == 0 {
        (0, 0)
    } else {
        match read_u64(cx, a[5]).and_then(|set| Ok((set, read_u64(cx, a[5].wrapping_add(8))?))) {
            Ok(mask) => mask,
            Err(e) => return Ok(e),
        }
    };
    if a[0] == 0 {
        match wait_mask(cell, cx, addr, size) {
            Err(e) => return Ok(e),
            Ok(Some(interrupted)) => return Err(interrupted),
            Ok(None) => {}
        }
        return match crate::select_sleep(cx, a[4], false) {
            Ok(until) => Err(sleep(cell, cx, until, 0)),
            Err(e) => {
                mask_back(cell, e);
                Ok(e)
            }
        };
    }
    masked(cell, cx, addr, size, |cx| {
        match poll::timespec_timeout(cx, a[4]) {
            Ok(timeout) => poll::select(cx, a, timeout),
            Err(e) => e,
        }
    })
}

/// A call that waited with a mask of its own ended with `result`: the
/// thread's mask comes back, unless the call waits on.
pub(crate) fn mask_back(cell: &mut Cell, result: i64) {
    if result == BLOCK {
        return;
    }
    let tid = cell.threads.current().tid;
    if let Some(t) = cell
        .signals
        .as_deref_mut()
        .and_then(|s| s.threads.iter_mut().find(|t| t.tid == tid))
        && let Some(mask) = t.saved.take()
    {
        t.mask = mask;
    }
}

/// `rt_sigtimedwait(set, info, timeout, sigsetsize)`: takes the lowest
/// signal of `set` pending for the thread, its `siginfo_t` written at
/// `info` (null: nowhere), without running a handler; waits for one until
/// the timeout (null: none), then `EAGAIN`. A handled signal outside
/// `set` ends the wait with `EINTR`.
pub(crate) fn rt_sigtimedwait<
    F: EntryFormat,
    M: PhysicalMemory,
    T,
    A: Frames,
    S: Kernel<F, M, A>,
>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    a: [u64; 6],
) -> Outcome {
    if a[3] != SIGSET {
        return done(cell, -EINVAL);
    }
    let set = match read_u64(cx, a[0]) {
        Ok(set) => set & !UNBLOCKABLE,
        Err(e) => return done(cell, e),
    };
    let timeout = match poll::timespec_timeout(cx, a[2]) {
        Ok(t) => t,
        Err(e) => return done(cell, e),
    };
    let tid = cell.threads.current().tid;
    if let Some(s) = cell.signals.as_deref_mut()
        && let Some(result) = take_one(s, cx, tid, set, a[1])
    {
        return done(cell, result);
    }
    if deliverable_now(cell) {
        cell.regs_mut().gpr[0] = (-EINTR) as u64;
        return Outcome::Signal;
    }
    if timeout == Some(0) {
        return done(cell, -EAGAIN);
    }
    cell.regs_mut().gpr[0] = (-EAGAIN) as u64;
    let until = timeout.map_or(u64::MAX, |ns| {
        cx.services
            .monotonic_ns()
            .saturating_add(ns)
            .min(u64::MAX - 1)
    });
    block(cell, cx, Blocking::TimedWait { set, info: a[1] }, until);
    Outcome::Block
}

/// Takes the lowest signal of `set` pending for thread `tid`, its
/// `siginfo_t` written at `info` (0: nowhere): the call's result, `None`
/// if none is pending.
fn take_one<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    s: &mut Signals,
    cx: &mut Context<'_, F, M, T, A, S>,
    tid: u32,
    set: u64,
    info: u64,
) -> Option<i64> {
    let ready = s.pending_for(tid) & set;
    if ready == 0 {
        return None;
    }
    let sig = ready.trailing_zeros() as u8 + 1;
    let taken = s.take(tid, sig).unwrap_or_default();
    if signals::realtime(sig) {
        cx.frames.credit(Signals::QUEUED_BYTES);
    }
    Some(if info != 0 && put_info(cx, info, sig, &taken).is_err() {
        -EFAULT
    } else {
        i64::from(sig)
    })
}

fn put_info<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    at: u64,
    sig: u8,
    info: &Info,
) -> Result<(), ()> {
    let mut buf = [0u8; 128];
    super::frame::siginfo(&mut buf, 0, sig, info);
    cx.write(at, &buf).map_err(|_| ())
}

/// Whether a call interrupted by a handler with `SA_RESTART` is made
/// again, as Linux makes it; others return `EINTR` (design D6).
fn restarts(arch: Arch, nr: u64) -> bool {
    use Sys::*;
    matches!(
        arch.decode(nr),
        Some(
            Read | Readv
                | Write
                | Writev
                | Pread
                | Pwrite
                | Recvfrom
                | Recvmsg
                | Sendto
                | Sendmsg
                | Accept
                | Accept4
                | Flock
                | Fcntl
        )
    )
}

/// Ends the waits signals now end (design D6), after a signal was sent to
/// the caller's cell: a thread in `rt_sigtimedwait` takes a signal of its
/// set; another waiting thread a handled signal goes to ends its wait as
/// its kind says (a call on descriptors made again with `SA_RESTART`
/// where Linux makes it, else `EINTR`; a sleep `EINTR` with the time
/// left), and one whose signal ends the cell runs to end it. A signal
/// sent to the cell goes to a waiting thread only if the caller blocks it
/// (design D4).
#[cold]
#[inline(never)]
pub(crate) fn wake_waiters<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
) {
    let current = cell.threads.current().tid;
    let order: alloc::vec::Vec<u32> = cell.threads.iter().map(|t| t.tid).collect();
    let now = cx.services.monotonic_ns();
    for &tid in &order {
        let Some(s) = cell.signals.as_deref_mut() else {
            return;
        };
        let Some(wait) = cell
            .threads
            .get(tid)
            .map(|t| t.wait)
            // A call that waits for a commit ends with it, as on Linux, and
            // a rest is no call.
            .filter(|&w| waits(w))
        else {
            continue;
        };
        let blocking = s.thread(tid).map_or(Blocking::None, |t| t.blocking);
        let result = match (wait, blocking) {
            (Wait::Sleep(_), Blocking::TimedWait { set, info }) => take_one(s, cx, tid, set, info),
            _ => None,
        };
        let result = match result {
            Some(r) => Some(r),
            None => {
                let Some(sig) = for_thread(s, tid, current, &order) else {
                    continue;
                };
                let action = s.action(sig);
                let Some(t) = cell.threads.get_mut(tid) else {
                    continue;
                };
                match wait {
                    _ if action.handler == SIG_DFL => None,
                    // Its count is its result, once the handler runs.
                    Wait::Io { .. } if t.done != 0 => None,
                    Wait::Io { .. }
                        if action.flags & SA_RESTART != 0
                            && restarts(arch, call_number(arch, &t.regs)) =>
                    {
                        None
                    }
                    Wait::Io { .. } => {
                        t.regs.pc += arch.syscall_len();
                        Some(-EINTR)
                    }
                    Wait::Sleep(until) => {
                        if let Blocking::Sleep { remaining } = blocking
                            && remaining != 0
                        {
                            let left = until.saturating_sub(now);
                            let mut ts = [0u8; 16];
                            ts[..8].copy_from_slice(&(left / 1_000_000_000).to_le_bytes());
                            ts[8..].copy_from_slice(&(left % 1_000_000_000).to_le_bytes());
                            // A time left nowhere to write is not written.
                            let _ = cx.write(remaining, &ts);
                        }
                        Some(-EINTR)
                    }
                    Wait::Futex { .. } => Some(-EINTR),
                    // Its handler runs, and then a call that moved nothing
                    // yet is made again, whatever `SA_RESTART` says: Linux
                    // does not interrupt it (design D6 of `add-volumes`).
                    _ => None, // [`Wait::Volume`]
                }
            }
        };
        let Some(t) = cell.threads.get_mut(tid) else {
            continue;
        };
        t.wait = match result {
            Some(r) => {
                t.regs.gpr[0] = r as u64;
                Wait::Ready
            }
            None if wait == Wait::Volume => Wait::Answered,
            None => Wait::Again,
        };
        if let Some(s) = cell.signals.as_deref_mut() {
            running_off(s, tid);
        }
    }
}

/// The current thread enters a handler of `action`: the call it was woken
/// to make again, and has not made yet, ends as if it still waited in it.
pub(super) fn made_again(cell: &mut Cell, arch: Arch, action: &signals::Action) {
    let t = cell.threads.current_mut();
    // One that moved bytes returns their count instead.
    if t.wait != Wait::Again || t.done != 0 {
        return;
    }
    if action.flags & SA_RESTART == 0 || !restarts(arch, call_number(arch, &t.regs)) {
        t.regs.pc += arch.syscall_len();
        t.regs.gpr[0] = (-EINTR) as u64;
    }
}

/// Whether posting `n` into `cell` would end a thread's wait, decided from
/// the cell's records alone: what [`wake_waiters`] would then do, which
/// may write the cell's memory (a sleep's time left, a wait's
/// `siginfo`). A signal the post drops (for a thread the cell does not
/// have, or ignored and held by no block), or that every waiting thread it
/// may go to blocks and does not wait for, wakes none.
pub(crate) fn wakes(cell: &Cell, n: &rhizo_cell::signals::Notice) -> bool {
    let b = signals::bit(n.sig);
    let dropped = match cell.signals.as_deref() {
        Some(s) => s.drops(n.sig, n.tid),
        // No record: nothing blocked, every action the default.
        None => signals::Action::default().ignores(n.sig) && b & UNBLOCKABLE == 0,
    };
    if dropped {
        return false;
    }
    cell.threads
        .iter()
        .filter(|t| (n.tid == 0 || t.tid == n.tid) && waits(t.wait))
        .any(|t| {
            let Some(s) = cell.signals.as_deref() else {
                return true; // not dropped: its default action acts
            };
            let open = s.mask(t.tid) & b & !UNBLOCKABLE == 0;
            let acts = b & UNBLOCKABLE != 0 || !s.action(n.sig).ignores(n.sig);
            waited(s, t, b) || (open && acts)
        })
}

/// Whether posting `n` into `cell` would end it once a thread takes it: it
/// [`wakes`] one, its action is the default, and no thread it may go to
/// waits for it (`rt_sigtimedwait`).
pub(crate) fn ends(cell: &Cell, n: &rhizo_cell::signals::Notice) -> bool {
    let b = signals::bit(n.sig);
    wakes(cell, n)
        && cell.signals.as_deref().is_none_or(|s| {
            let mut to = (cell.threads.iter()).filter(|t| n.tid == 0 || t.tid == n.tid);
            s.action(n.sig).handler == SIG_DFL && !to.any(|t| waited(s, t, b))
        })
}

/// Whether thread `t` waits for signal `b` (its bit) in `rt_sigtimedwait`.
fn waited(s: &Signals, t: &Thread, b: u64) -> bool {
    matches!(t.wait, Wait::Sleep(_))
        && s.thread(t.tid).is_some_and(
            |ts| matches!(ts.blocking, Blocking::TimedWait { set, .. } if set & b != 0),
        )
}

/// Whether a thread in `wait` waits in a call a signal can end. Not one that
/// makes a process, which would then exist and be told to nobody: its
/// handler runs once the host answered (design D3 of `add-cell-processes`).
fn waits(wait: Wait) -> bool {
    !wait.is_ready() && !matches!(wait, Wait::Commit { .. } | Wait::Reply | Wait::Rest(_))
}

/// The waiting thread's call is over (it runs next); its saved mask stays
/// for the frame of the handler it runs.
fn running_off(s: &mut Signals, tid: u32) {
    if let Some(t) = s.threads.iter_mut().find(|t| t.tid == tid) {
        t.blocking = Blocking::None;
    }
}

/// The lowest signal thread `tid` takes now: sent to it, or sent to the
/// cell and going to it rather than to the caller `current` (design D4).
fn for_thread(s: &Signals, tid: u32, current: u32, order: &[u32]) -> Option<u8> {
    let mut set = s.pending_for(tid) & !(s.mask(tid) & !UNBLOCKABLE);
    while set != 0 {
        let sig = set.trailing_zeros() as u8 + 1;
        // One a block held while ignored wakes nothing.
        if signals::bit(sig) & UNBLOCKABLE == 0 && s.action(sig).ignores(sig) {
            set &= set - 1;
            continue;
        }
        let own = s
            .thread(tid)
            .is_some_and(|t| t.pending & signals::bit(sig) != 0)
            || s.queued.iter().any(|q| q.sig == sig && q.tid == tid);
        if own || s.choose(sig, current, order.iter().copied()) == Some(tid) {
            return Some(sig);
        }
        set &= set - 1;
    }
    None
}

/// The number of the call a thread waiting with registers `regs` makes.
fn call_number(arch: Arch, regs: &rhizo_cell::Registers) -> u64 {
    match arch {
        Arch::Aarch64 => regs.gpr[8],
        Arch::X86_64 => regs.gpr[0],
    }
}
