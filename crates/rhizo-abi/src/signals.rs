//! Signal system calls (change `add-signals`, design D3 and D4) over the
//! cell's signal record (`rhizo_cell::signals`). A call that makes a signal
//! deliverable to the cell returns [`Outcome::Signal`]; the kernel delivers
//! it before the cell's code runs again.

use crate::{
    Arch, Context, EAGAIN, EBADF, EFAULT, EINVAL, ENOMEM, EPERM, EPIPE, ESRCH, Kernel, Outcome,
    Services, Sockets, put,
};
use frame::{BadFrame, Delivery, UserMemory};
use rhizo_cap::{Object, Rights};
use rhizo_cell::signals::{
    self, Action, Info, Notice, SA_KEPT, SIG_DFL, SIG_IGN, SIGPIPE, SIGSEGV, SS_DISABLE, Signals,
    UNBLOCKABLE, bit,
};
use rhizo_cell::space::Frames;
use rhizo_cell::threads::{Thread, Wait};
use rhizo_cell::{Cell, USER_END};
use rhizo_fs::{Files, Kind};
use rhizo_hal::{PhysicalMemory, Tlb};
use rhizo_mm::paging::{EntryFormat, PageFlags, PageSize};
use rhizo_net::Type;

pub mod frame;
mod timer;
pub(crate) mod waits;

pub(crate) use rhizo_cell::signals::{
    SA_NODEFER, SA_ONSTACK, SA_RESETHAND, SA_RESTART, SA_RESTORER,
};
pub(crate) use timer::{alarm, fire as fire_timer, getitimer, setitimer};
pub(crate) use waits::{masked, pselect6, rt_sigtimedwait, sleep, suspend, wake_waiters};

/// `si_code` of a signal sent with `kill`.
pub(crate) const SI_USER: i32 = 0;
/// `si_code` of a signal sent with `tgkill` or `tkill`.
pub(crate) const SI_TKILL: i32 = -6;

/// `ss_flags`: the thread runs on its alternate stack.
const SS_ONSTACK: u32 = 1;
/// The smallest alternate stack (`MINSIGSTKSZ`): what a frame takes.
const fn min_stack(x86_64: bool) -> u64 {
    if x86_64 { 2048 } else { 5120 }
}

/// The size of a signal set in the calls (`sigsetsize`).
const SIGSET: u64 = 8;

/// The cell's signal record, made if it has none; counted against its
/// memory (design D2). `Err(-ENOMEM)` when the memory is not there.
fn record<'s, F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    signals: &'s mut Option<alloc::boxed::Box<Signals>>,
    cx: &mut Context<'_, F, M, T, A, S>,
) -> Result<&'s mut Signals, i64> {
    if signals.is_none() {
        if !cx.store(Signals::BYTES) {
            return Err(-ENOMEM);
        }
        *signals = Some(Signals::boxed());
    }
    Ok(signals.as_mut().expect("made above"))
}

/// Thread `tid`'s entry in the cell's record, made (and counted) if it has
/// none.
fn entry<'s, F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    signals: &'s mut Option<alloc::boxed::Box<Signals>>,
    cx: &mut Context<'_, F, M, T, A, S>,
    tid: u32,
) -> Result<&'s mut signals::ThreadSignals, i64> {
    let s = record(signals, cx)?;
    if s.thread(tid).is_none() && !cx.store(Signals::THREAD_BYTES) {
        return Err(-ENOMEM);
    }
    Ok(s.thread_mut(tid))
}

/// Gives back what a thread that exits held of the cell's record.
pub(crate) fn thread_gone<A: Frames>(cell: &mut Cell, frames: &mut A, tid: u32) {
    if let Some(s) = cell.signals.as_mut() {
        frames.credit(s.remove_thread(tid));
    }
}

/// Whether a thread of the cell can take a signal now: what makes a call
/// return [`Outcome::Signal`].
fn deliverable(cell: &Cell) -> bool {
    cell.signals
        .as_deref()
        .is_some_and(|s| cell.threads.iter().any(|t| s.deliverable(t.tid).is_some()))
}

/// Stores `result` and gives the outcome: [`Outcome::Signal`] when a
/// signal is now deliverable to the cell.
fn done(cell: &mut Cell, result: i64) -> Outcome {
    cell.regs_mut().gpr[0] = result as u64;
    if result >= 0 && deliverable(cell) {
        Outcome::Signal
    } else {
        Outcome::Resume
    }
}

fn read_u64<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
) -> Result<u64, i64> {
    let mut b = [0u8; 8];
    cx.read(addr, &mut b).map_err(|_| -EFAULT)?;
    Ok(u64::from_le_bytes(b))
}

/// `rt_sigaction(sig, act, oldact, sigsetsize)`.
pub(crate) fn rt_sigaction<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    x86_64: bool,
    a: [u64; 6],
) -> i64 {
    let (sig, act, old, size) = (a[0], a[1], a[2], a[3]);
    if size != SIGSET || !(1..=u64::from(signals::NSIG)).contains(&sig) {
        return -EINVAL;
    }
    // Without signal state, a cell of one thread does not note that a call it
    // was woken to make again was made: none is left, and a handler ends none.
    cell.threads.current_mut().wait = Wait::Ready;
    let sig = sig as u8;
    let new = if act == 0 {
        None
    } else {
        if bit(sig) & UNBLOCKABLE != 0 {
            return -EINVAL;
        }
        // handler, flags, restorer, mask (`struct kernel_sigaction`).
        let mut raw = [0u8; 32];
        if cx.read(act, &mut raw).is_err() {
            return -EFAULT;
        }
        let w = |i: usize| u64::from_le_bytes(raw[i * 8..i * 8 + 8].try_into().unwrap_or_default());
        let action = Action {
            handler: w(0),
            flags: w(1) & SA_KEPT,
            restorer: if w(1) & SA_RESTORER != 0 { w(2) } else { 0 },
            mask: w(3) & !UNBLOCKABLE,
        };
        let handled = action.handler != SIG_DFL && action.handler != SIG_IGN;
        // Snapshots refuse a handler or restorer the cell cannot run
        // (design D11): refused here first.
        if action.handler >= USER_END || action.restorer >= USER_END {
            return -EFAULT;
        }
        // On x86_64 a handler returns only through its restorer (design D5).
        if x86_64 && handled && action.flags & SA_RESTORER == 0 {
            return -EINVAL;
        }
        Some(action)
    };
    let current = cell
        .signals
        .as_deref()
        .map_or(Action::default(), |s| s.action(sig));
    if old != 0 {
        let mut raw = [0u8; 32];
        for (i, w) in [
            current.handler,
            current.flags,
            current.restorer,
            current.mask,
        ]
        .into_iter()
        .enumerate()
        {
            raw[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        if put(cx, old, &raw) != 0 {
            return -EFAULT;
        }
    }
    let Some(new) = new else {
        return 0;
    };
    if cell.signals.is_none() && new == Action::default() {
        return 0; // the default stays the default: no record
    }
    match record(&mut cell.signals, cx) {
        Ok(s) => {
            // Queued signals an action that now ignores drops give back
            // what they were counted for.
            let before = s.bytes();
            s.set_action(sig, new);
            cx.frames.credit(before - s.bytes());
            0
        }
        Err(e) => e,
    }
}

/// `rt_sigprocmask(how, set, oldset, sigsetsize)` on the calling thread.
pub(crate) fn rt_sigprocmask<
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
    let result = sigprocmask(cell, cx, a);
    done(cell, result)
}

fn sigprocmask<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    a: [u64; 6],
) -> i64 {
    const SIG_BLOCK: u64 = 0;
    const SIG_UNBLOCK: u64 = 1;
    const SIG_SETMASK: u64 = 2;
    let (how, set, old, size) = (a[0], a[1], a[2], a[3]);
    if size != SIGSET {
        return -EINVAL;
    }
    let tid = cell.threads.current().tid;
    let mask = cell.signals.as_deref().map_or(0, |s| s.mask(tid));
    let new = if set == 0 {
        None
    } else {
        let set = match read_u64(cx, set) {
            Ok(set) => set,
            Err(e) => return e,
        };
        Some(
            match how {
                SIG_BLOCK => mask | set,
                SIG_UNBLOCK => mask & !set,
                SIG_SETMASK => set,
                _ => return -EINVAL,
            } & !UNBLOCKABLE,
        )
    };
    if old != 0 && put(cx, old, &mask.to_le_bytes()) != 0 {
        return -EFAULT;
    }
    match new {
        Some(new) if new != mask => match entry(&mut cell.signals, cx, tid) {
            Ok(t) => {
                t.mask = new;
                drop_ignored(cell, cx, tid);
                0
            }
            Err(e) => e,
        },
        _ => 0,
    }
}

/// `rt_sigpending(set, sigsetsize)`: what is pending for the calling
/// thread and blocked by it.
pub(crate) fn rt_sigpending<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cell: &Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    set: u64,
    size: u64,
) -> i64 {
    if size > SIGSET {
        return -EINVAL;
    }
    let tid = cell.threads.current().tid;
    let pending = cell
        .signals
        .as_deref()
        .map_or(0, |s| s.pending_for(tid) & s.mask(tid));
    put(cx, set, &pending.to_le_bytes()[..size as usize])
}

/// `sigaltstack(ss, old_ss)` of the calling thread (`stack_t`: `ss_sp`,
/// `ss_flags`, `ss_size`, 24 bytes).
pub(crate) fn sigaltstack<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    x86_64: bool,
    ss: u64,
    old: u64,
) -> i64 {
    let tid = cell.threads.current().tid;
    let sp = cell.regs().sp;
    let stack = cell
        .signals
        .as_deref()
        .and_then(|s| s.thread(tid))
        .map_or(signals::ThreadSignals::new(tid).stack, |t| t.stack);
    let on = stack.flags & SS_DISABLE == 0 && sp.wrapping_sub(stack.sp) < stack.size;
    if old != 0 {
        let flags = if on { SS_ONSTACK } else { stack.flags };
        let mut raw = [0u8; 24];
        raw[..8].copy_from_slice(&stack.sp.to_le_bytes());
        raw[8..12].copy_from_slice(&flags.to_le_bytes());
        raw[16..].copy_from_slice(&stack.size.to_le_bytes());
        if put(cx, old, &raw) != 0 {
            return -EFAULT;
        }
    }
    if ss == 0 {
        return 0;
    }
    let mut raw = [0u8; 24];
    if cx.read(ss, &mut raw).is_err() {
        return -EFAULT;
    }
    if on {
        return -EPERM;
    }
    let new_sp = u64::from_le_bytes(raw[..8].try_into().unwrap_or_default());
    let flags = u32::from_le_bytes(raw[8..12].try_into().unwrap_or_default());
    let size = u64::from_le_bytes(raw[16..].try_into().unwrap_or_default());
    let new = match flags {
        SS_DISABLE => signals::ThreadSignals::new(tid).stack,
        0 | SS_ONSTACK if size < min_stack(x86_64) => return -ENOMEM,
        0 | SS_ONSTACK if new_sp >= USER_END || USER_END - new_sp < size => return -EFAULT,
        0 | SS_ONSTACK => signals::AltStack {
            sp: new_sp,
            flags: 0,
            size,
        },
        _ => return -EINVAL,
    };
    if new == stack {
        return 0;
    }
    match entry(&mut cell.signals, cx, tid) {
        Ok(t) => {
            t.stack = new;
            0
        }
        Err(e) => e,
    }
}

/// What `siginfo_t` says of a signal `cell` sends with `code`: its number
/// as the sender.
fn from(cell: &Cell, code: i32) -> Info {
    Info {
        code,
        pid: cell.pid,
        addr: 0,
    }
}

/// Makes `sig` pending on `cell` (`tid` 0) or one of its threads, with
/// `info`, its record charged to it: `Ok(())` also when it is ignored or
/// coalesced.
fn post<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    sig: u8,
    tid: u32,
    info: Info,
) -> Result<(), i64> {
    let dropped = match cell.signals.as_deref() {
        Some(s) => s.drops(sig, tid),
        // No record: no mask, every action the default.
        None => Action::default().ignores(sig) && bit(sig) & UNBLOCKABLE == 0,
    };
    if dropped {
        return Ok(()); // no record for it
    }
    let rt = signals::realtime(sig);
    if rt && !cx.store(Signals::QUEUED_BYTES) {
        return Err(-EAGAIN);
    }
    let made = match tid {
        0 => Ok(()),
        tid => entry(&mut cell.signals, cx, tid).map(|_| ()),
    };
    let s = match made.and_then(|()| record(&mut cell.signals, cx)) {
        Ok(s) => s,
        Err(e) => {
            if rt {
                cx.frames.credit(Signals::QUEUED_BYTES);
            }
            return Err(e);
        }
    };
    match s.post(sig, tid, info) {
        Ok(added) => {
            if rt && !added {
                cx.frames.credit(Signals::QUEUED_BYTES);
            }
            Ok(())
        }
        Err(signals::Full::Queue) => {
            cx.frames.credit(Signals::QUEUED_BYTES);
            Err(-EAGAIN)
        }
    }
}

/// The cell's memory, as frames are written and read through its pager.
struct Memory<'c, 'a, F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    &'c mut Context<'a, F, M, T, A, S>,
);

impl<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>> UserMemory
    for Memory<'_, '_, F, M, T, A, S>
{
    fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), BadFrame> {
        self.0.write(addr, data).map_err(|_| BadFrame)
    }

    fn read(&mut self, addr: u64, out: &mut [u8]) -> Result<(), BadFrame> {
        self.0.read(addr, out).map_err(|_| BadFrame)
    }
}

/// What [`deliver`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivered {
    /// Nothing: no signal the thread can take.
    Nothing,
    /// Handlers were entered: the thread's registers, FP/SIMD state
    /// included, changed in memory.
    Handler,
    /// The cell ends by this signal (its default action, or a frame that
    /// could not be written: `SIGSEGV`).
    Ends(u8),
}

/// Where an AArch64 handler without a restorer returns: the return page
/// at [`USER_END`] (design D5), mapped read-only and executable the first
/// time a handler needs it. `Err` if it cannot be.
fn return_page<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
) -> Result<u64, BadFrame> {
    if cx.pt.translate(cx.mem, USER_END).is_some() {
        return Ok(USER_END);
    }
    let phys = cx.services.return_page().ok_or(BadFrame)?;
    let mapped = cx
        .pt
        .unshare_path(cx.mem, cx.frames, cx.tlb, USER_END)
        .and_then(|()| {
            cx.pt.map(
                cx.mem,
                &mut || cx.frames.alloc(),
                USER_END,
                phys,
                PageSize::Small,
                PageFlags::USER,
            )
        });
    if mapped.is_err() {
        cx.frames.free(phys, PageSize::Small);
        return Err(BadFrame);
    }
    Ok(USER_END)
}

/// Delivers the signals the current thread of `cell` can take now (design
/// D4): ignored ones are dropped, a default action that terminates ends
/// the cell, and each handler gets a frame below the last, so they run
/// lowest number first, as on Linux.
#[cold]
#[inline(never)]
pub(crate) fn deliver<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
) -> Delivered {
    let current = cell.threads.current();
    // Its call ends first, as it makes it again.
    if let Wait::Closed = current.wait {
        return Delivered::Nothing;
    }
    let tid = current.tid;
    let mut done = Delivered::Nothing;
    if cell.threads.alarm != u64::MAX {
        timer::fire(cell, cx, arch);
    }
    drop_ignored(cell, cx, tid);
    // Between two pieces of a call only what ends the cell comes (design D2
    // of `bound-long-calls`).
    let current = cell.threads.current();
    if current.done & Thread::CUT != 0 || current.wait == Wait::Cut {
        let ends = cell.signals.as_deref().and_then(|s| s.fatal(tid));
        return ends.map_or(Delivered::Nothing, Delivered::Ends);
    }
    loop {
        let Some(s) = cell.signals.as_deref_mut() else {
            return done;
        };
        let Some(sig) = s.deliverable(tid) else {
            waits::running(s, tid);
            cell.threads.look_again();
            return done;
        };
        let info = s.take(tid, sig).unwrap_or_default();
        if signals::realtime(sig) {
            cx.frames.credit(Signals::QUEUED_BYTES);
        }
        let action = s.action(sig);
        if action.ignores(sig) {
            continue;
        }
        if action.handler == SIG_DFL {
            return Delivered::Ends(sig);
        }
        if done == Delivered::Nothing {
            cx.services.save_fp(&mut cell.regs_mut().fp);
        }
        waits::made_again(cell, arch, &action);
        if enter(cell, cx, arch, sig, info, action, None).is_err() {
            return Delivered::Ends(SIGSEGV);
        }
        done = Delivered::Handler;
    }
}

/// Enters the handler of `sig` (whose action is `action`) on the current
/// thread of `cell`, whose FP/SIMD state is in memory: the frame on its
/// stack, the handler's mask, `SA_RESETHAND`. `Err` when the
/// frame cannot be written: the cell ends with `SIGSEGV`.
fn enter<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
    sig: u8,
    info: Info,
    action: Action,
    esr: Option<u64>,
) -> Result<(), BadFrame> {
    // A call that moved bytes and waited ends with their count, before the
    // handler makes calls of its own (design D2 of `complete-blocking-calls`).
    let current = cell.threads.current_mut();
    let tid = current.tid;
    if current.done & Thread::CUT != 0 {
        // A fault between two pieces: the call is made again from its start.
        current.done = 0;
    } else if current.done != 0 {
        current.regs.gpr[0] = core::mem::take(&mut current.done).into();
        current.regs.pc += arch.syscall_len();
    } else if let Wait::Closed = current.wait {
        // A fault before it made its call again: over, as there.
        current.regs.gpr[0] = (-EBADF) as u64;
        current.regs.pc += arch.syscall_len();
    }
    current.wait = Wait::Ready;
    let Some(s) = cell.signals.as_deref() else {
        return Err(BadFrame);
    };
    let thread = s.thread(tid).copied();
    // After a call that waited with a mask of its own, the frame keeps the
    // mask from before the call (design D3).
    let mask = thread.and_then(|t| t.saved).unwrap_or_else(|| s.mask(tid));
    let stack = thread.map_or(signals::ThreadSignals::new(tid).stack, |t| t.stack);
    let return_page = match arch {
        Arch::Aarch64 if action.flags & SA_RESTORER == 0 => match return_page(cx) {
            Ok(at) => at,
            Err(BadFrame) => return Err(BadFrame),
        },
        _ => 0,
    };
    let d = Delivery {
        sig,
        info,
        handler: action.handler,
        flags: action.flags,
        restorer: action.restorer,
        mask,
        stack,
        return_page,
        esr,
    };
    let regs = *cell.regs();
    match frame::build(arch, &regs, &d, &mut Memory(cx)) {
        Ok(entered) => *cell.regs_mut() = entered,
        Err(BadFrame) => return Err(BadFrame),
    }
    let blocked = action.mask
        | if action.flags & SA_NODEFER == 0 {
            bit(sig)
        } else {
            0
        };
    match entry(&mut cell.signals, cx, tid) {
        Ok(t) => {
            t.mask = (t.mask | blocked) & !UNBLOCKABLE;
            t.saved = None;
        }
        Err(_) => return Err(BadFrame),
    }
    if action.flags & SA_RESETHAND != 0
        && let Some(s) = cell.signals.as_deref_mut()
    {
        s.set_action(sig, Action::default());
    }
    Ok(())
}

/// A fault of the current thread of `cell` that the kernel does not
/// resolve raised `sig` with `info` (`esr`: the AArch64 syndrome; design
/// D7): its handler is entered, unless the signal is blocked, ignored or
/// has its default action, which a fault cannot escape: the cell ends.
#[cold]
#[inline(never)]
pub(crate) fn fault<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
    sig: u8,
    info: Info,
    esr: Option<u64>,
) -> Delivered {
    let tid = cell.threads.current().tid;
    let Some(s) = cell.signals.as_deref() else {
        return Delivered::Ends(sig);
    };
    let action = s.action(sig);
    if action.handler == SIG_DFL || action.ignores(sig) || s.mask(tid) & bit(sig) != 0 {
        return Delivered::Ends(sig);
    }
    cx.services.save_fp(&mut cell.regs_mut().fp);
    match enter(cell, cx, arch, sig, info, action, esr) {
        Ok(()) => Delivered::Handler,
        Err(BadFrame) => Delivered::Ends(SIGSEGV),
    }
}

/// `rt_sigreturn()`: a handler returned (design D5). Only what a cell may
/// set comes back from its frame; a frame that fails a check ends the cell
/// with `SIGSEGV`. Returns [`Outcome::Signal`]: the thread's FP/SIMD state
/// is the frame's, and a signal the old mask unblocks is delivered.
#[cold]
#[inline(never)]
pub(crate) fn rt_sigreturn<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
) -> Outcome {
    let regs = *cell.regs();
    let Ok(restored) = frame::restore(arch, &regs, &mut Memory(cx)) else {
        return Outcome::Signaled(SIGSEGV);
    };
    *cell.regs_mut() = restored.regs;
    cx.services.fp_replaced();
    let tid = cell.threads.current().tid;
    let current = cell
        .signals
        .as_deref()
        .and_then(|s| s.thread(tid))
        .copied()
        .unwrap_or(signals::ThreadSignals::new(tid));
    let stack = current.stack;
    // The alternate stack the frame names, when it is one `sigaltstack`
    // would set and the thread is not on the current one.
    let sp = restored.regs.sp;
    let on = stack.flags & SS_DISABLE == 0 && sp.wrapping_sub(stack.sp) < stack.size;
    let new = restored.stack;
    let stack = match new.flags & !SS_ONSTACK {
        _ if on || new == stack => stack,
        SS_DISABLE => signals::ThreadSignals::new(tid).stack,
        0 if new.size >= min_stack(arch == Arch::X86_64)
            && new.sp < USER_END
            && USER_END - new.sp >= new.size =>
        {
            signals::AltStack { flags: 0, ..new }
        }
        _ => stack,
    };
    if (restored.mask, stack) != (current.mask, current.stack) {
        match entry(&mut cell.signals, cx, tid) {
            Ok(t) => {
                t.mask = restored.mask;
                t.stack = stack;
                drop_ignored(cell, cx, tid);
            }
            Err(_) => return Outcome::Signaled(SIGSEGV),
        }
    }
    Outcome::Signal
}

/// `MSG_NOSIGNAL`: a `send` that raises no `SIGPIPE`.
const MSG_NOSIGNAL: u64 = 0x4000;

/// A write or send on `fd` (with `send` flags `flags`) returned `EPIPE`:
/// on a pipe or stream socket, and without `MSG_NOSIGNAL`, it also raises
/// `SIGPIPE` on the calling thread (design D7). Channels and the other
/// entries of `/run/rhizo` are sequenced-packet sockets: they only return
/// `EPIPE`. Stores the result and gives the outcome.
#[cold]
#[inline(never)]
pub(crate) fn broken_pipe<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u64,
    flags: u64,
) -> Outcome {
    // The count, if the write moved bytes before its pipe broke.
    cell.regs_mut().gpr[0] = match core::mem::take(&mut cell.threads.current_mut().done) {
        0 => (-EPIPE) as u64,
        done => done.into(),
    };
    let fd = fd as u32;
    let stream = match cx.fs.look(|t| t.kind(fd)) {
        Ok(Kind::Pipe) => true,
        Ok(Kind::Socket) => cx
            .fs
            .look(|t| t.socket(fd))
            .ok()
            .and_then(|h| cx.net.net().kind(h).ok())
            .is_some_and(|(_, ty)| ty == Type::Stream),
        _ => false,
    };
    if !stream || flags & MSG_NOSIGNAL != 0 {
        return Outcome::Resume;
    }
    let tid = cell.threads.current().tid;
    // No room for the record: the call still returns `EPIPE`.
    let info = from(cell, SI_USER);
    let _ = post(cell, cx, SIGPIPE, tid, info);
    if deliverable(cell) {
        Outcome::Signal
    } else {
        Outcome::Resume
    }
}

/// A signal number from a call: `Ok(None)` for 0 (a check, nothing sent).
/// A call that sent a signal to the caller's cell ended with `result`: the
/// waits it ends end (design D6), and the result is stored.
fn sent<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
    result: i64,
) -> Outcome {
    if result == 0 && cell.threads.len() > 1 {
        waits::wake_waiters(cell, cx, arch);
    }
    done(cell, result)
}

fn signal_number(sig: u64) -> Result<Option<u8>, i64> {
    match sig {
        0 => Ok(None),
        1..=64 => Ok(Some(sig as u8)),
        _ => Err(-EINVAL),
    }
}

/// `sig` (`None`: only the check) made pending on the caller's own cell
/// (`tid` 0) or one of its threads, sent with `code`; the call's result.
fn own<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    sig: Option<u8>,
    tid: u32,
    code: i32,
) -> i64 {
    let Some(sig) = sig else {
        return 0;
    };
    let info = from(cell, code);
    post(cell, cx, sig, tid, info).map_or_else(|e| e, |()| 0)
}

/// The cell numbered `pid` in the caller's domain, if the caller may
/// signal it (design D8): one of its descendants, or a cell on which it
/// holds a handle with the signal right. `EPERM` for a cell whose handle
/// it holds without that right, `ESRCH` for every other number, whether a
/// cell has it or not.
fn reach<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cell: &Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    pid: u32,
) -> Result<u32, i64> {
    let hs = cx.net.handles().ok_or(-ESRCH)?;
    let target = hs.tree.numbered(cell.domain, pid).ok_or(-ESRCH)?;
    let on = Object::Cell(target);
    if hs.tree.is_ancestor(cell.id, target) || hs.grants.holds(cell.id, on, Rights::SIGNAL) {
        Ok(target)
    } else if hs.grants.holds(cell.id, on, Rights::NONE) {
        Err(-EPERM)
    } else {
        Err(-ESRCH)
    }
}

/// `sig` (`None`: only the check) sent with `code` to thread `tid` (0: the
/// cell) of the cell numbered `pid` in the caller's domain: a notice the
/// kernel posts (design D8); `EAGAIN` past its bounds.
fn to_cell<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cell: &Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    pid: u32,
    tid: u32,
    sig: Option<u8>,
    code: i32,
) -> i64 {
    let target = match reach(cell, cx, pid) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let Some(sig) = sig else {
        return 0;
    };
    let notice = Notice {
        target,
        tid,
        sig,
        domain: cell.domain,
        info: from(cell, code),
    };
    if cx.net.notify(notice, cell.id) {
        0
    } else {
        -EAGAIN
    }
}

/// `pidfd_send_signal(fd, sig, info, flags)` on a descriptor of a cell
/// handle's `/run/rhizo/cell/<label>` entry opened with `O_PATH` (design
/// D8): the cell the caller's handle under that label names, if it holds
/// the signal right (`EPERM` without it, `ESRCH` if the caller holds no
/// handle under that label any more). `info` must be null and `flags` 0
/// (`EINVAL`); `EBADF` on any other descriptor. `si_pid` is the sender's
/// number only within its own domain, 0 otherwise.
pub(crate) fn pidfd_send_signal<
    F: EntryFormat,
    M: PhysicalMemory,
    T,
    A: Frames,
    S: Kernel<F, M, A>,
>(
    cell: &Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    a: [u64; 6],
) -> i64 {
    let sig = match signal_number(a[1]) {
        Ok(_) if a[2] != 0 || a[3] != 0 => return -EINVAL,
        Ok(sig) => sig,
        Err(e) => return e,
    };
    let Ok(label) = u32::try_from(a[0]).map_err(drop).and_then(|fd| {
        cx.fs
            .look(|t| t.handle_label(fd).map(<[u8]>::to_vec))
            .map_err(drop)
    }) else {
        return -EBADF;
    };
    let Some(hs) = cx.net.handles() else {
        return -ESRCH;
    };
    let Some(x) = hs
        .grants
        .held_by(cell.id)
        .map(|(_, x)| x)
        .find(|x| matches!(x.object(), Object::Cell(_)) && x.label().as_bytes() == &label[..])
    else {
        return -ESRCH;
    };
    let (Object::Cell(target), rights) = (x.object(), x.rights()) else {
        unreachable!("found a cell handle");
    };
    if !rights.contains(Rights::SIGNAL) {
        return -EPERM;
    }
    let near = hs.tree.domain(target) == Some(cell.domain);
    let Some(sig) = sig else {
        return 0;
    };
    let info = Info {
        pid: if near { cell.pid } else { 0 },
        ..from(cell, SI_USER)
    };
    let notice = Notice {
        target,
        tid: 0,
        sig,
        domain: cell.domain,
        info,
    };
    if cx.net.notify(notice, cell.id) {
        0
    } else {
        -EAGAIN
    }
}

/// `kill(pid, sig)`: the caller itself (its own number, 0, and its negated
/// number: its process group, the cell alone), or another cell of its
/// domain by its number, negated or not (design D3, D8). `-1` (every cell
/// it may signal) is `ESRCH`.
pub(crate) fn kill<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
    pid: u64,
    sig: u64,
) -> Outcome {
    let pid = pid as i64 as i32;
    let result = match signal_number(sig) {
        Err(e) => e,
        Ok(_) if pid == -1 => -ESRCH,
        Ok(sig) if pid == 0 || pid.unsigned_abs() == cell.pid => own(cell, cx, sig, 0, SI_USER),
        Ok(sig) => to_cell(cell, cx, pid.unsigned_abs(), 0, sig, SI_USER),
    };
    sent(cell, cx, arch, result)
}

/// `tgkill(tgid, tid, sig)` (`tgid` `None` for `tkill`, which names a thread
/// of the caller): a thread of the caller's own cell, or thread `tid` of
/// another cell of its domain (design D8); the kernel drops a signal for
/// a thread that cell does not have.
pub(crate) fn tgkill<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
    tgid: Option<u64>,
    tid: u64,
    sig: u64,
) -> Outcome {
    let (tgid, tid) = (tgid.map(|g| g as i64), tid as i64);
    let result = match signal_number(sig) {
        Err(e) => e,
        Ok(_) if tid <= 0 || tgid.is_some_and(|g| g <= 0) => -EINVAL,
        Ok(sig) if tgid.is_none_or(|g| g == i64::from(cell.pid)) => match u32::try_from(tid) {
            Ok(t) if cell.threads.get(t).is_some() => own(cell, cx, sig, t, SI_TKILL),
            _ => -ESRCH,
        },
        Ok(sig) => match (tgid.map(u32::try_from), u32::try_from(tid)) {
            (Some(Ok(pid)), Ok(t)) => to_cell(cell, cx, pid, t, sig, SI_TKILL),
            _ => -ESRCH,
        },
    };
    sent(cell, cx, arch, result)
}

/// Drops the ignored signals pending that thread `tid` no longer blocks
/// (see `Signals::drop_ignored`), the room of real-time ones given back.
pub(super) fn drop_ignored<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    tid: u32,
) {
    if let Some(s) = cell.signals.as_deref_mut() {
        let n = s.drop_ignored(tid) as u64;
        if n != 0 {
            cx.frames.credit(n * Signals::QUEUED_BYTES);
        }
    }
}

/// A notice from another cell or the host (design D8): `sig` made pending
/// on `cell` or its thread `tid`, its record charged to it, and the
/// threads it interrupts woken (design D6). A signal for a thread the cell
/// does not have, or past its queue, is dropped. Returns whether a thread
/// of `cell` can run now.
pub(crate) fn notice<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
    n: Notice,
) -> bool {
    if (n.tid == 0 || cell.threads.get(n.tid).is_some())
        && post(cell, cx, n.sig, n.tid, n.info).is_ok()
    {
        waits::wake_waiters(cell, cx, arch);
    }
    cell.threads.iter().any(|t| t.wait.is_ready())
}

/// See [`Abi::notice_ends`](crate::Abi::notice_ends).
pub(crate) fn notice_ends(cell: &Cell, n: &Notice) -> bool {
    waits::ends(cell, n)
}

/// See [`Abi::notice_wakes`](crate::Abi::notice_wakes).
pub(crate) fn notice_wakes(cell: &Cell, n: &Notice) -> bool {
    waits::wakes(cell, n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{DATA, World};
    use crate::{Arch, EINTR, Outcome};
    use rhizo_cell::signals::{
        SA_SIGINFO, SIGBUS, SIGFPE, SIGILL, SIGKILL, SIGRTMIN, SIGSTOP, SIGTERM, SIGTRAP, SIGUSR1,
        SIGUSR2,
    };
    use rhizo_cell::threads::Wait;

    // AArch64 numbers.
    const RT_SIGACTION: u64 = 134;
    const RT_SIGPROCMASK: u64 = 135;
    const RT_SIGPENDING: u64 = 136;
    const SIGALTSTACK: u64 = 132;
    const KILL: u64 = 129;
    const TKILL: u64 = 130;
    const TGKILL: u64 = 131;
    const CLONE: u64 = 220;

    fn word(w: &World, at: u64) -> u64 {
        u64::from_le_bytes(w.peek(at, 8).try_into().unwrap())
    }

    fn act(w: &mut World, at: u64, handler: u64, flags: u64, restorer: u64, mask: u64) {
        let mut raw = Vec::new();
        for v in [handler, flags, restorer, mask] {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        w.poke(at, &raw);
    }

    #[test]
    fn signals_old_action_read_back() {
        let mut w = World::new(Arch::Aarch64);
        assert!(w.cell.signals.is_none(), "no record before");
        act(
            &mut w,
            DATA,
            0x40_2000,
            SA_SIGINFO | SA_RESTART | 1 << 20,
            0,
            bit(SIGUSR2) | bit(SIGKILL),
        );
        let r = w.call(RT_SIGACTION, &[SIGUSR1.into(), DATA, DATA + 64, 8]);
        assert_eq!(r, (0, Outcome::Resume));
        assert_eq!(word(&w, DATA + 64), 0, "the old action: the default");
        assert_eq!(
            w.call(RT_SIGACTION, &[SIGUSR1.into(), 0, DATA + 64, 8]).0,
            0
        );
        assert_eq!(word(&w, DATA + 64), 0x40_2000);
        assert_eq!(
            word(&w, DATA + 72),
            SA_SIGINFO | SA_RESTART,
            "unknown flags dropped"
        );
        assert_eq!(word(&w, DATA + 88), bit(SIGUSR2), "SIGKILL never blocked");
        assert!(w.cell.signals.is_some());
        // Wrong sizes and numbers.
        assert_eq!(
            w.call(RT_SIGACTION, &[SIGUSR1.into(), DATA, 0, 16]).0,
            -EINVAL
        );
        assert_eq!(w.call(RT_SIGACTION, &[0, DATA, 0, 8]).0, -EINVAL);
        assert_eq!(w.call(RT_SIGACTION, &[65, DATA, 0, 8]).0, -EINVAL);
        assert_eq!(w.call(RT_SIGACTION, &[SIGUSR1.into(), 8, 0, 8]).0, -EFAULT);
        act(&mut w, DATA, USER_END, 0, 0, 0);
        assert_eq!(
            w.call(RT_SIGACTION, &[SIGUSR1.into(), DATA, 0, 8]).0,
            -EFAULT
        );
    }

    #[test]
    fn signals_kill_and_stop_refused() {
        let mut w = World::new(Arch::Aarch64);
        act(&mut w, DATA, 0x40_2000, 0, 0, 0);
        for sig in [SIGKILL, SIGSTOP] {
            assert_eq!(w.call(RT_SIGACTION, &[sig.into(), DATA, 0, 8]).0, -EINVAL);
            // Reading their action back is allowed.
            assert_eq!(w.call(RT_SIGACTION, &[sig.into(), 0, DATA + 64, 8]).0, 0);
        }
        w.poke(DATA, &u64::MAX.to_le_bytes());
        assert_eq!(w.call(RT_SIGPROCMASK, &[2, DATA, 0, 8]).0, 0);
        assert_eq!(w.call(RT_SIGPROCMASK, &[0, 0, DATA + 8, 8]).0, 0);
        assert_eq!(
            word(&w, DATA + 8),
            !UNBLOCKABLE,
            "SIGKILL and SIGSTOP never blocked"
        );
        assert_eq!(w.call(RT_SIGPENDING, &[DATA + 16, 8]).0, 0);
        assert_eq!(word(&w, DATA + 16), 0);
    }

    #[test]
    fn signals_x86_64_handlers_need_a_restorer() {
        let mut w = World::new(Arch::X86_64);
        act(&mut w, DATA, 0x40_2000, SA_SIGINFO, 0, 0);
        assert_eq!(w.call(13, &[SIGUSR1.into(), DATA, 0, 8]).0, -EINVAL);
        act(&mut w, DATA, SIG_IGN, 0, 0, 0);
        assert_eq!(
            w.call(13, &[SIGUSR1.into(), DATA, 0, 8]).0,
            0,
            "ignoring needs none"
        );
        act(
            &mut w,
            DATA,
            0x40_2000,
            SA_SIGINFO | SA_RESTORER,
            0x40_3000,
            0,
        );
        assert_eq!(w.call(13, &[SIGUSR1.into(), DATA, 0, 8]).0, 0);
        assert_eq!(
            w.cell.signals.as_ref().unwrap().action(SIGUSR1).restorer,
            0x40_3000
        );
    }

    #[test]
    fn signals_masks() {
        let mut w = World::new(Arch::Aarch64);
        w.poke(DATA, &(bit(SIGUSR1) | bit(SIGUSR2)).to_le_bytes());
        assert_eq!(
            w.call(RT_SIGPROCMASK, &[0, DATA, DATA + 8, 8]).0,
            0,
            "SIG_BLOCK"
        );
        assert_eq!(word(&w, DATA + 8), 0);
        w.poke(DATA, &bit(SIGUSR1).to_le_bytes());
        assert_eq!(
            w.call(RT_SIGPROCMASK, &[1, DATA, DATA + 8, 8]).0,
            0,
            "SIG_UNBLOCK"
        );
        assert_eq!(word(&w, DATA + 8), bit(SIGUSR1) | bit(SIGUSR2));
        assert_eq!(w.call(RT_SIGPROCMASK, &[0, 0, DATA + 8, 8]).0, 0);
        assert_eq!(word(&w, DATA + 8), bit(SIGUSR2));
        assert_eq!(w.call(RT_SIGPROCMASK, &[7, DATA, 0, 8]).0, -EINVAL);
        assert_eq!(w.call(RT_SIGPROCMASK, &[0, DATA, 0, 4]).0, -EINVAL);
        assert_eq!(w.call(RT_SIGPROCMASK, &[0, 8, 0, 8]).0, -EFAULT);
        // Masks are per thread.
        let tid = w.call(CLONE, &[0x0005_0f00, 0, 0, 0, 0]).0 as u32;
        assert!(w.cell.threads.make_current(tid));
        assert_eq!(w.call(RT_SIGPROCMASK, &[0, 0, DATA + 8, 8]).0, 0);
        assert_eq!(word(&w, DATA + 8), 0, "a new thread's own mask");
    }

    #[test]
    fn signals_outcome_only_when_one_became_deliverable() {
        let mut w = World::new(Arch::Aarch64);
        act(&mut w, DATA, 0x40_2000, 0, 0, 0);
        assert_eq!(w.call(RT_SIGACTION, &[SIGUSR1.into(), DATA, 0, 8]).0, 0);
        let me = u64::from(w.cell.pid);
        // Blocked: pending, nothing to deliver.
        w.poke(DATA, &bit(SIGUSR1).to_le_bytes());
        assert_eq!(
            w.call(RT_SIGPROCMASK, &[0, DATA, 0, 8]),
            (0, Outcome::Resume)
        );
        assert_eq!(w.call(KILL, &[me, SIGUSR1.into()]), (0, Outcome::Resume));
        assert_eq!(w.call(KILL, &[me, SIGUSR1.into()]), (0, Outcome::Resume));
        assert_eq!(w.call(RT_SIGPENDING, &[DATA + 16, 8]).0, 0);
        assert_eq!(word(&w, DATA + 16), bit(SIGUSR1));
        // Unblocking it makes it deliverable.
        assert_eq!(
            w.call(RT_SIGPROCMASK, &[1, DATA, 0, 8]),
            (0, Outcome::Signal)
        );
        let s = w.cell.signals.as_mut().unwrap();
        let info = s.take(w.cell.threads.current().tid, SIGUSR1).unwrap();
        assert_eq!((info.code, info.pid), (SI_USER, w.cell.pid));
        assert_eq!(
            s.take(w.cell.threads.current().tid, SIGUSR1),
            None,
            "coalesced"
        );
        // Sent unblocked: at once.
        assert_eq!(w.call(KILL, &[0, SIGUSR1.into()]), (0, Outcome::Signal));
        w.cell.signals.as_mut().unwrap().pending = 0;
        // An ignored signal: nothing.
        assert_eq!(w.call(KILL, &[me, 17]), (0, Outcome::Resume), "SIGCHLD");
        // Signal 0 checks; others are out of reach for now.
        assert_eq!(w.call(KILL, &[me, 0]), (0, Outcome::Resume));
        assert_eq!(w.call(KILL, &[me + 1, SIGTERM.into()]).0, -ESRCH);
        assert_eq!(
            w.call(KILL, &[u64::MAX, SIGTERM.into()]).0,
            -ESRCH,
            "kill(-1)"
        );
        assert_eq!(w.call(KILL, &[me, 65]).0, -EINVAL);
    }

    #[test]
    fn signals_default_terminating_signal_is_deliverable() {
        let mut w = World::new(Arch::Aarch64);
        assert!(w.cell.signals.is_none());
        let me = u64::from(w.cell.pid);
        assert_eq!(w.call(KILL, &[me, SIGTERM.into()]), (0, Outcome::Signal));
        assert!(
            w.cell.signals.is_some(),
            "made for a signal it does not ignore"
        );
    }

    #[test]
    fn signals_to_threads() {
        let mut w = World::new(Arch::Aarch64);
        act(&mut w, DATA, 0x40_2000, 0, 0, 0);
        w.call(RT_SIGACTION, &[SIGUSR1.into(), DATA, 0, 8]);
        let me = w.cell.pid;
        let other = w.call(CLONE, &[0x0005_0f00, 0, 0, 0, 0]).0 as u64;
        // tgkill to the other thread: deliverable to it, not to the caller.
        assert_eq!(
            w.call(TGKILL, &[me.into(), other, SIGUSR1.into()]),
            (0, Outcome::Signal)
        );
        let s = w.cell.signals.as_ref().unwrap();
        assert_eq!(s.deliverable(w.cell.threads.current().tid), None);
        assert_eq!(s.deliverable(other as u32), Some(SIGUSR1));
        assert_eq!(s.infos[usize::from(SIGUSR1 - 1)].code, SI_TKILL);
        assert_eq!(
            w.call(TGKILL, &[(me + 1).into(), other, SIGUSR1.into()]).0,
            -ESRCH
        );
        assert_eq!(w.call(TKILL, &[999, SIGUSR1.into()]).0, -ESRCH);
        assert_eq!(w.call(TKILL, &[0, SIGUSR1.into()]).0, -EINVAL);
        // The thread exits: its entry and what it held are given back.
        let held = w.frames.kernel;
        assert!(w.cell.threads.make_current(other as u32));
        w.call(93, &[0]);
        let thread = size_of::<rhizo_cell::threads::Thread>() as u64;
        assert_eq!(held - w.frames.kernel, thread + Signals::THREAD_BYTES);
        assert!(
            w.cell
                .signals
                .as_ref()
                .unwrap()
                .thread(other as u32)
                .is_none()
        );
    }

    #[test]
    fn signals_realtime_queue_full() {
        let mut w = World::new(Arch::Aarch64);
        act(&mut w, DATA, 0x40_2000, 0, 0, 0);
        w.call(RT_SIGACTION, &[SIGRTMIN.into(), DATA, 0, 8]);
        w.poke(DATA, &bit(SIGRTMIN).to_le_bytes());
        w.call(RT_SIGPROCMASK, &[0, DATA, 0, 8]);
        let before = w.frames.kernel;
        for _ in 0..signals::RT_QUEUED_MAX {
            assert_eq!(w.call(KILL, &[0, SIGRTMIN.into()]).0, 0);
        }
        assert_eq!(w.call(KILL, &[0, SIGRTMIN.into()]).0, -EAGAIN);
        assert_eq!(
            w.frames.kernel - before,
            signals::RT_QUEUED_MAX as u64 * Signals::QUEUED_BYTES,
            "each queued signal counted, the refused one not"
        );
    }

    #[test]
    fn signals_record_counted_and_refused_without_memory() {
        let mut w = World::new(Arch::Aarch64);
        w.frames.kernel_limit = w.frames.kernel + Signals::BYTES - 1;
        act(&mut w, DATA, 0x40_2000, 0, 0, 0);
        assert_eq!(
            w.call(RT_SIGACTION, &[SIGUSR1.into(), DATA, 0, 8]).0,
            -ENOMEM
        );
        assert!(w.cell.signals.is_none());
    }

    #[test]
    fn signals_alternate_stack() {
        let mut w = World::new(Arch::Aarch64);
        assert_eq!(w.call(SIGALTSTACK, &[0, DATA]).0, 0);
        assert_eq!(w.peek(DATA + 8, 4), SS_DISABLE.to_le_bytes(), "none yet");
        let stack = |w: &mut World, sp: u64, flags: u32, size: u64| {
            let mut raw = [0u8; 24];
            raw[..8].copy_from_slice(&sp.to_le_bytes());
            raw[8..12].copy_from_slice(&flags.to_le_bytes());
            raw[16..].copy_from_slice(&size.to_le_bytes());
            w.poke(DATA + 64, &raw);
        };
        stack(&mut w, 0x50_0000, 0, 4096);
        assert_eq!(
            w.call(SIGALTSTACK, &[DATA + 64, 0]).0,
            -ENOMEM,
            "below MINSIGSTKSZ"
        );
        stack(&mut w, 0x50_0000, 4, 8192);
        assert_eq!(w.call(SIGALTSTACK, &[DATA + 64, 0]).0, -EINVAL);
        stack(&mut w, 0x50_0000, 0, 8192);
        assert_eq!(w.call(SIGALTSTACK, &[DATA + 64, DATA]).0, 0);
        assert_eq!(w.call(SIGALTSTACK, &[0, DATA]).0, 0);
        assert_eq!(word(&w, DATA), 0x50_0000);
        assert_eq!(w.peek(DATA + 8, 4), [0; 4]);
        assert_eq!(word(&w, DATA + 16), 8192);
        // On it: read back as such, and it cannot change.
        w.cell.regs_mut().sp = 0x50_1000;
        assert_eq!(w.call(SIGALTSTACK, &[DATA + 64, DATA]).0, -EPERM);
        assert_eq!(w.peek(DATA + 8, 4), SS_ONSTACK.to_le_bytes());
    }

    /// A stack of four pages below `STACK`, the thread's `sp` at its top.
    const STACK: u64 = 0x30_4000;

    fn with_stack(arch: Arch) -> World {
        let mut w = World::new(arch);
        let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
        w.map(STACK - 0x4000, 0x4000, rw);
        w.cell.regs_mut().sp = STACK - 0x100;
        w
    }

    /// Installs a handler for `sig` (with a restorer on x86_64).
    fn handle(w: &mut World, x86: bool, sig: u8, flags: u64, mask: u64) {
        let (flags, restorer) = if x86 {
            (flags | SA_RESTORER, 0x40_3000)
        } else {
            (flags, 0)
        };
        act(w, DATA, 0x40_2000, flags, restorer, mask);
        let nr = if x86 { 13 } else { RT_SIGACTION };
        assert_eq!(w.call(nr, &[sig.into(), DATA, 0, 8]).0, 0);
    }

    fn raise(w: &mut World, x86: bool, sig: u8) -> Outcome {
        let nr = if x86 { 62 } else { KILL };
        w.call(nr, &[0, sig.into()]).1
    }

    #[test]
    fn signals_handler_entered_and_returned() {
        for arch in [Arch::Aarch64, Arch::X86_64] {
            let x86 = arch == Arch::X86_64;
            let mut w = with_stack(arch);
            w.services.return_page = Some(w.frame());
            handle(&mut w, x86, SIGUSR1, 0, bit(SIGUSR2));
            assert_eq!(raise(&mut w, x86, SIGUSR1), Outcome::Signal);
            w.cell.regs_mut().gpr[7] = 0x7777;
            w.cell.regs_mut().fp.0[3] = 0x3333;
            let before = *w.cell.regs();
            assert_eq!(w.deliver(), Delivered::Handler);
            let tid = w.cell.threads.current().tid;
            let regs = *w.cell.regs();
            assert_eq!(regs.pc, 0x40_2000, "{arch:?}");
            assert!(regs.sp < before.sp && regs.sp >= STACK - 0x4000);
            let s = w.cell.signals.as_deref().unwrap();
            assert_eq!(
                s.mask(tid),
                bit(SIGUSR1) | bit(SIGUSR2),
                "blocked meanwhile"
            );
            assert_eq!(s.deliverable(tid), None, "taken");
            if x86 {
                assert_eq!(regs.gpr[5], u64::from(SIGUSR1), "rdi");
                assert_eq!(word(&w, regs.sp), 0x40_3000, "pretcode: the restorer");
                // The handler's `ret` pops it.
                w.cell.regs_mut().sp += 8;
            } else {
                assert_eq!(regs.gpr[0], u64::from(SIGUSR1));
                assert_eq!(regs.gpr[30], USER_END, "the return page");
                let page = w.translate(USER_END).expect("mapped");
                assert_eq!(Some(page.phys), w.services.return_page);
                assert!(!page.flags.is_writable());
                assert!(!page.flags.contains(PageFlags::NO_EXECUTE));
            }
            // The handler clobbers registers, then returns.
            w.cell.regs_mut().gpr[7] = 1;
            let nr = if x86 { 15 } else { 139 };
            assert_eq!(w.call(nr, &[]).1, Outcome::Signal);
            assert_eq!(w.services.fp_replaced, 1);
            let after = *w.cell.regs();
            assert_eq!((after.pc, after.sp), (before.pc, before.sp), "{arch:?}");
            assert_eq!(after.gpr[7], 0x7777);
            assert_eq!(after.fp.0[3], 0x3333, "FP/SIMD state from the frame");
            let s = w.cell.signals.as_deref().unwrap();
            assert_eq!(s.mask(tid), 0, "the mask from before the handler");
        }
    }

    #[test]
    fn signals_several_handlers_lowest_first() {
        let mut w = with_stack(Arch::Aarch64);
        w.services.return_page = Some(w.frame());
        handle(&mut w, false, SIGUSR1, 0, 0);
        handle(&mut w, false, SIGUSR2, SA_NODEFER | SA_RESETHAND, 0);
        w.poke(DATA + 64, &(bit(SIGUSR1) | bit(SIGUSR2)).to_le_bytes());
        w.call(RT_SIGPROCMASK, &[0, DATA + 64, 0, 8]);
        raise(&mut w, false, SIGUSR2);
        raise(&mut w, false, SIGUSR1);
        w.call(RT_SIGPROCMASK, &[1, DATA + 64, 0, 8]);
        let sp = w.cell.regs().sp;
        assert_eq!(w.deliver(), Delivered::Handler);
        // SIGUSR1's frame first, then SIGUSR2's below it: SIGUSR2's handler
        // runs first, with SIGUSR1 blocked from the first delivery.
        let regs = *w.cell.regs();
        assert_eq!(regs.gpr[0], u64::from(SIGUSR2));
        assert!(regs.sp < sp - 2 * 4096);
        let s = w.cell.signals.as_deref().unwrap();
        let tid = w.cell.threads.current().tid;
        assert_eq!(s.mask(tid), bit(SIGUSR1), "SA_NODEFER: SIGUSR2 not blocked");
        assert_eq!(s.action(SIGUSR2), Action::default(), "SA_RESETHAND");
        assert_eq!(s.action(SIGUSR1).handler, 0x40_2000);
    }

    #[test]
    fn signals_default_and_bad_frames_end_the_cell() {
        let mut w = with_stack(Arch::Aarch64);
        assert_eq!(raise(&mut w, false, SIGTERM), Outcome::Signal);
        assert_eq!(w.deliver(), Delivered::Ends(SIGTERM));
        // A handler whose frame cannot be written: SIGSEGV.
        let mut w = with_stack(Arch::Aarch64);
        handle(&mut w, false, SIGUSR1, SA_RESTORER, 0);
        w.cell.regs_mut().sp = 0x7000_0000;
        raise(&mut w, false, SIGUSR1);
        assert_eq!(w.deliver(), Delivered::Ends(SIGSEGV));
        // Nothing to deliver: nothing changes.
        let mut w = with_stack(Arch::Aarch64);
        let before = *w.cell.regs();
        assert_eq!(w.deliver(), Delivered::Nothing);
        assert_eq!(*w.cell.regs(), before);
        // A handler without a restorer and no return page: SIGSEGV.
        handle(&mut w, false, SIGUSR1, 0, 0);
        raise(&mut w, false, SIGUSR1);
        assert_eq!(w.deliver(), Delivered::Ends(SIGSEGV));
        // `rt_sigreturn` with no frame below the stack pointer.
        let mut w = with_stack(Arch::Aarch64);
        w.cell.regs_mut().sp = 0x7000_0000;
        assert_eq!(w.call(139, &[]).1, Outcome::Signaled(SIGSEGV));
    }

    #[test]
    fn signals_faults_enter_their_handler() {
        for arch in [Arch::Aarch64, Arch::X86_64] {
            let x86 = arch == Arch::X86_64;
            let mut w = with_stack(arch);
            handle(&mut w, x86, SIGSEGV, SA_SIGINFO | SA_RESTORER, 0);
            let info = Info {
                code: 1,
                pid: 0,
                addr: 0xdead_0000,
            };
            let esr = (!x86).then_some(0x9200_0046);
            assert_eq!(w.fault(SIGSEGV, info, esr), Delivered::Handler, "{arch:?}");
            let regs = *w.cell.regs();
            assert_eq!(regs.pc, 0x40_2000);
            // `si_code` and `si_addr` of the `siginfo_t` the handler gets.
            let at = if x86 { regs.gpr[4] } else { regs.gpr[1] };
            assert_eq!(w.peek(at + 8, 4), 1i32.to_le_bytes(), "SEGV_MAPERR");
            assert_eq!(word(&w, at + 16), 0xdead_0000, "si_addr");
            let tid = w.cell.threads.current().tid;
            let s = w.cell.signals.as_deref().unwrap();
            assert_eq!(s.mask(tid), bit(SIGSEGV), "blocked in its handler");
        }
    }

    #[test]
    fn signals_faults_cannot_be_blocked_or_ignored() {
        let info = Info::default();
        // No signal state, or the default action: the cell ends.
        let mut w = with_stack(Arch::Aarch64);
        assert_eq!(w.fault(SIGSEGV, info, None), Delivered::Ends(SIGSEGV));
        handle(&mut w, false, SIGUSR1, SA_RESTORER, 0);
        assert_eq!(w.fault(SIGBUS, info, None), Delivered::Ends(SIGBUS));
        // A handler, but the signal blocked: as if it had none.
        handle(&mut w, false, SIGILL, SA_RESTORER, 0);
        w.poke(DATA + 64, &bit(SIGILL).to_le_bytes());
        w.call(RT_SIGPROCMASK, &[0, DATA + 64, 0, 8]);
        let before = *w.cell.regs();
        assert_eq!(w.fault(SIGILL, info, None), Delivered::Ends(SIGILL));
        assert_eq!(*w.cell.regs(), before, "no frame");
        // Ignored.
        act(&mut w, DATA, SIG_IGN, 0, 0, 0);
        w.call(RT_SIGACTION, &[SIGFPE.into(), DATA, 0, 8]);
        assert_eq!(w.fault(SIGFPE, info, None), Delivered::Ends(SIGFPE));
        // A frame that cannot be written: SIGSEGV.
        let mut w = with_stack(Arch::Aarch64);
        handle(&mut w, false, SIGTRAP, SA_RESTORER, 0);
        w.cell.regs_mut().sp = 0x7000_0000;
        assert_eq!(w.fault(SIGTRAP, info, None), Delivered::Ends(SIGSEGV));
    }

    #[test]
    fn signals_queued_ones_give_their_memory_back() {
        let mut w = with_stack(Arch::Aarch64);
        handle(&mut w, false, SIGRTMIN, SA_RESTORER, 0);
        // The thread's entry first, so only the queue's memory moves.
        w.poke(DATA + 64, &bit(SIGUSR2).to_le_bytes());
        w.call(RT_SIGPROCMASK, &[0, DATA + 64, 0, 8]);
        let used = w.frames.kernel;
        raise(&mut w, false, SIGRTMIN);
        assert!(w.frames.kernel > used);
        let queued = w.frames.kernel;
        assert_eq!(w.deliver(), Delivered::Handler);
        assert!(w.frames.kernel < queued, "credited when taken");
        // And when an action that ignores drops them.
        w.cell.signals.as_mut().unwrap().threads[0].mask = bit(SIGRTMIN);
        raise(&mut w, false, SIGRTMIN);
        let queued = w.frames.kernel;
        act(&mut w, DATA, SIG_IGN, 0, 0, 0);
        w.call(RT_SIGACTION, &[SIGRTMIN.into(), DATA, 0, 8]);
        assert!(w.frames.kernel < queued, "credited when dropped");
    }

    // Calls that wait (AArch64 numbers).
    const PIPE2: u64 = 59;
    const READ: u64 = 63;
    const NANOSLEEP: u64 = 101;
    const FUTEX: u64 = 98;
    const PPOLL: u64 = 73;
    const RT_SIGSUSPEND: u64 = 133;
    const RT_SIGTIMEDWAIT: u64 = 137;

    /// A world with a stack, a handler for `SIGUSR1` with `flags`, and a
    /// second thread; returns the caller's thread and the other one.
    fn two_threads(flags: u64) -> (World, u32, u32) {
        let mut w = with_stack(Arch::Aarch64);
        w.services.return_page = Some(w.frame());
        handle(&mut w, false, SIGUSR1, flags, 0);
        let me = w.cell.threads.current().tid;
        let other = w.call(CLONE, &[0x0005_0f00, 0, 0, 0, 0]).0 as u32;
        (w, me, other)
    }

    fn one_thread() -> World {
        let mut w = with_stack(Arch::Aarch64);
        w.services.return_page = Some(w.frame());
        w
    }

    /// Another cell sends `sig` to the current thread.
    fn notify(w: &mut World, sig: u8) {
        let notice = Notice {
            target: w.cell.id,
            tid: w.cell.threads.current().tid,
            sig,
            domain: 0,
            info: Info::default(),
        };
        assert!(w.notice(notice), "a thread runs");
    }

    /// Thread `from` sends `sig` to thread `to` with `tgkill`.
    fn send(w: &mut World, from: u32, to: u32, sig: u8) -> Outcome {
        assert!(w.cell.threads.make_current(from));
        let pid = w.cell.pid;
        let out = w.call(TGKILL, &[pid.into(), to.into(), sig.into()]);
        assert_eq!(out.0, 0);
        out.1
    }

    /// The thread `tid`'s wait, result and program counter.
    fn waiting(w: &World, tid: u32) -> (Wait, i64, u64) {
        let t = w.cell.threads.get(tid).unwrap();
        (t.wait, t.regs.gpr[0] as i64, t.regs.pc)
    }

    /// The current thread blocks reading an empty pipe; returns the
    /// program counter of its call.
    fn read_empty_pipe(w: &mut World) -> u64 {
        assert_eq!(w.call(PIPE2, &[DATA + 0x100, 0]).0, 0);
        let fd = u64::from(u32::from_le_bytes(
            w.peek(DATA + 0x100, 4).try_into().unwrap(),
        ));
        let pc = w.cell.regs().pc;
        assert_eq!(w.call(READ, &[fd, DATA + 0x200, 8]).1, Outcome::Block);
        // The harness made it runnable again: it waits, as in the kernel.
        w.cell.threads.current_mut().wait = Wait::Io { until: None };
        pc
    }

    /// Another thread closed the descriptor of a call, and the thread
    /// faults before it makes the call again (its code is gone): the call
    /// is over when the handler runs, whose own calls are others.
    #[test]
    fn signals_fault_before_a_closed_call_is_made_again() {
        let (mut w, me, other) = two_threads(0);
        handle(&mut w, false, SIGSEGV, 0, 0);
        let pc = read_empty_pipe(&mut w);
        let fd = w.cell.regs().gpr[0];
        assert!(w.cell.threads.make_current(other));
        assert_eq!(w.call(57, &[fd]).0, 0);
        assert!(w.cell.threads.make_current(me));
        assert_eq!(w.fault(SIGSEGV, Info::default(), None), Delivered::Handler);
        let pid = w.cell.pid;
        assert_eq!(w.call(172, &[]).0, pid.into(), "the handler's call");
        w.call(139, &[]);
        assert_eq!(waiting(&w, me), (Wait::Ready, -EBADF, pc), "past its call");
    }

    #[test]
    fn signals_sa_restart_read() {
        // With SA_RESTART the read is made again after the handler.
        let (mut w, me, other) = two_threads(SA_RESTART);
        let pc = read_empty_pipe(&mut w);
        assert_eq!(send(&mut w, other, me, SIGUSR1), Outcome::Signal);
        let (wait, _, at) = waiting(&w, me);
        assert_eq!((wait, at), (Wait::Again, pc - 4), "at its call again");
        assert_eq!(w.cell.threads.get(me).unwrap().regs.gpr[8], READ);
        // Without it, the read returns EINTR past its call.
        let (mut w, me, other) = two_threads(0);
        let pc = read_empty_pipe(&mut w);
        send(&mut w, other, me, SIGUSR1);
        assert_eq!(waiting(&w, me), (Wait::Ready, -EINTR, pc));
        // The handler runs when the thread does.
        assert!(w.cell.threads.make_current(me));
        assert_eq!(w.deliver(), Delivered::Handler);
    }

    const GETRANDOM: u64 = 278;
    const BUFFER: u64 = 0x50_0000;
    /// Four pieces of a long call and 100 bytes.
    const LONG: u64 = 4 * 16 * 1024 + 100;

    /// Two threads, the first to fill `LONG` bytes at `BUFFER` in a cell
    /// whose CPU is wanted at every piece; handles `sig`.
    fn long_call(sig: u8) -> (World, u32, u32) {
        let (mut w, me, other) = two_threads(0);
        handle(&mut w, false, sig, 0, 0);
        let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
        w.map(BUFFER, 0x12000, rw);
        w.services.wanted = true;
        assert!(w.cell.threads.make_current(me));
        (w, me, other)
    }

    /// The current thread makes its long call, or goes on with it, for one
    /// piece: as the kernel does, from the instruction after the call.
    fn piece(w: &mut World) -> (i64, Outcome) {
        w.cell.regs_mut().pc += 4;
        w.call(GETRANDOM, &[BUFFER, LONG, 0])
    }

    #[test]
    fn signals_a_long_call_gives_up_the_cpu_and_goes_on() {
        let (mut w, me, other) = long_call(SIGUSR1);
        let pc = w.cell.regs().pc;
        for _ in 0..4 {
            assert_eq!(piece(&mut w).1, Outcome::Yield);
            assert_eq!(w.cell.regs().pc, pc, "back at its call");
            // Another thread is served in between, and its calls are whole.
            assert!(w.cell.threads.make_current(other));
            assert_eq!(w.call(GETRANDOM, &[DATA, 300, 0]), (300, Outcome::Resume));
            assert!(w.cell.threads.make_current(me));
        }
        assert_eq!(piece(&mut w).0, LONG as i64);
        assert_eq!(w.cell.regs().pc, pc + 4);
        assert_eq!(w.services.random, LONG + 4 * 300, "none made twice");
        let bytes = w.peek(BUFFER, LONG as usize + 1);
        assert!(bytes[..LONG as usize].iter().all(|&b| b == 0xa5));
        assert_eq!(bytes[LONG as usize], 0);
        // Nobody waits: it is not cut.
        w.services.wanted = false;
        assert_eq!(piece(&mut w).0, LONG as i64);
        assert_eq!(w.cell.regs().pc, pc + 8);
    }

    /// Two threads in the middle of their calls when the cell is copied: in
    /// the copy both start again, whichever runs first and is cut again.
    #[test]
    fn signals_a_copy_makes_cut_calls_from_their_start() {
        let (mut w, me, other) = long_call(SIGUSR1);
        let regs = *w.cell.regs();
        w.cell.threads.get_mut(other).unwrap().regs = regs;
        for tid in [me, other] {
            assert!(w.cell.threads.make_current(tid));
            assert_eq!(piece(&mut w).1, Outcome::Yield);
            assert_eq!(piece(&mut w).1, Outcome::Yield);
        }
        w.services.random = 0;
        // What a copy does not take from its source.
        w.abi = crate::Abi::new(Arch::Aarch64);
        for tid in [other, me, other, me] {
            assert!(w.cell.threads.make_current(tid));
            assert_eq!(piece(&mut w).1, Outcome::Yield);
        }
        w.services.wanted = false;
        for tid in [me, other] {
            assert!(w.cell.threads.make_current(tid));
            assert_eq!(piece(&mut w).0, LONG as i64);
        }
        assert_eq!(w.services.random, 2 * LONG, "every byte its own");
    }

    /// Spec `linux-abi`, "Device files": a long read of a device gives up the
    /// CPU as `getrandom` does, a copy's bytes are its own, and a descriptor
    /// closed under it ends it with the bytes it gave.
    #[test]
    fn signals_a_long_read_of_a_device_is_cut() {
        for path in [&b"/dev/urandom"[..], b"/dev/zero"] {
            let (mut w, me, other) = long_call(SIGUSR1);
            let flags = rhizo_fs::OpenFlags {
                read: true,
                ..Default::default()
            };
            let fd = u64::from(w.fs.open(None, path, flags, 0).unwrap());
            let read = |w: &mut World| {
                w.cell.regs_mut().pc += 4;
                w.call(63 /* read */, &[fd, BUFFER, LONG])
            };
            let pc = w.cell.regs().pc;
            for _ in 0..4 {
                assert_eq!(read(&mut w).1, Outcome::Yield);
                assert_eq!(w.cell.regs().pc, pc, "back at its call");
            }
            assert_eq!(read(&mut w).0, LONG as i64);
            let given = if path == b"/dev/zero" { 0 } else { LONG };
            assert_eq!(w.services.random, given);
            // A copy in the middle starts again.
            assert_eq!(read(&mut w).1, Outcome::Yield);
            w.abi = crate::Abi::new(Arch::Aarch64);
            w.services.random = 0;
            w.services.wanted = false;
            assert_eq!(read(&mut w).0, LONG as i64);
            assert_eq!(w.services.random, given, "every byte its own");
            // `readv` may end short.
            w.services.wanted = true;
            let iov = [BUFFER, LONG].map(u64::to_le_bytes).concat();
            w.poke(DATA, &iov);
            assert_eq!(w.call(65 /* readv */, &[fd, DATA, 1]).0, 16 * 1024);
            // Of many small buffers too, and it leaves no count, with which a
            // copy would go on after bytes its source has.
            let small: Vec<u8> = (0..1024u64)
                .flat_map(|i| [BUFFER + i * 100, 100].map(u64::to_le_bytes).concat())
                .collect();
            w.poke(BUFFER + LONG - 16 * 1024, &small);
            let (n, out) = w.call(65 /* readv */, &[fd, BUFFER + LONG - 16 * 1024, 1024]);
            assert!(
                out == Outcome::Resume && n < 20 * 1024,
                "{n} bytes in one go"
            );
            assert_eq!(w.cell.threads.current().done, 0);
            // Closed by another thread between two pieces.
            assert_eq!(read(&mut w).1, Outcome::Yield);
            assert!(w.cell.threads.make_current(other));
            assert_eq!(w.call(57 /* close */, &[fd]).0, 0);
            assert!(w.cell.threads.make_current(me));
            assert_eq!(read(&mut w).0, 16 * 1024, "the bytes given");
            // In a copy, whose own bytes are to come, it gave none yet.
            let fd = u64::from(w.fs.open(None, path, flags, 0).unwrap());
            w.cell.regs_mut().pc += 4;
            assert_eq!(w.call(63, &[fd, BUFFER, LONG]).1, Outcome::Yield);
            w.abi = crate::Abi::new(Arch::Aarch64);
            assert!(w.cell.threads.make_current(other));
            assert_eq!(w.call(57, &[fd]).0, 0);
            assert!(w.cell.threads.make_current(me));
            w.cell.regs_mut().pc += 4;
            assert_eq!(w.call(63, &[fd, BUFFER, LONG]).0, -9);
        }
    }

    /// Another thread unmaps the buffer between two pieces.
    #[test]
    fn signals_a_cut_call_loses_its_buffer() {
        for pieces in [1, 3] {
            let (mut w, me, other) = long_call(SIGUSR1);
            let pc = w.cell.regs().pc;
            for _ in 0..pieces {
                assert_eq!(piece(&mut w).1, Outcome::Yield);
            }
            assert!(w.cell.threads.make_current(other));
            assert_eq!(w.call(215, &[BUFFER, 0x12000]).0, 0, "munmap");
            assert!(w.cell.threads.make_current(me));
            assert_eq!(piece(&mut w).0, pieces * 16 * 1024, "the bytes given");
            assert_eq!(w.cell.regs().pc, pc + 4);
            assert_eq!(w.cell.threads.current().done, 0);
            // Gone before its first byte.
            assert_eq!(piece(&mut w), (-EFAULT, Outcome::Resume));
        }
    }

    #[test]
    fn signals_wait_for_the_end_of_a_cut_call() {
        let (mut w, me, other) = long_call(SIGUSR1);
        let pc = w.cell.regs().pc;
        assert_eq!(piece(&mut w).1, Outcome::Yield);
        send(&mut w, other, me, SIGUSR1);
        assert!(w.cell.threads.make_current(me));
        for _ in 0..3 {
            assert_eq!(w.deliver(), Delivered::Nothing);
            assert_eq!(piece(&mut w).1, Outcome::Yield);
        }
        assert_eq!(w.deliver(), Delivered::Nothing);
        assert_eq!(piece(&mut w), (LONG as i64, Outcome::Signal));
        assert_eq!(w.deliver(), Delivered::Handler);
        w.call(139, &[]);
        assert_eq!(waiting(&w, me), (Wait::Ready, LONG as i64, pc + 4));
    }

    /// The same for a write to the console, which has a count; with one
    /// thread too, whose calls otherwise look at nothing first.
    #[test]
    fn signals_wait_for_the_end_of_a_cut_write() {
        const LEN: u64 = 3 * 4096 + 5;
        for alone in [false, true] {
            let (mut w, me, other) = long_call(SIGUSR1);
            if alone {
                assert!(w.cell.threads.make_current(other));
                assert!(w.cell.threads.exit_current().is_some());
            }
            let piece = |w: &mut World| {
                w.cell.regs_mut().pc += 4;
                w.call(64, &[1, BUFFER, LEN])
            };
            assert_eq!(piece(&mut w).1, Outcome::Yield);
            if alone {
                notify(&mut w, SIGUSR1);
            } else {
                send(&mut w, other, me, SIGUSR1);
            }
            assert!(w.cell.threads.make_current(me));
            assert_eq!(w.deliver(), Delivered::Nothing);
            let regs = *w.cell.regs();
            assert_eq!(piece(&mut w).1, Outcome::Yield);
            assert_eq!(w.cell.regs().pc, regs.pc);
            assert_eq!(w.deliver(), Delivered::Nothing);
            assert_eq!(piece(&mut w).1, Outcome::Yield);
            assert_eq!(piece(&mut w), (LEN as i64, Outcome::Signal));
            assert_eq!(w.deliver(), Delivered::Handler);
            assert_eq!(w.services.console.bytes().len() as u64, LEN);
        }
    }

    #[test]
    fn signals_that_end_the_cell_come_between_two_pieces() {
        const SIGTERM: u8 = 15;
        let (mut w, me, other) = long_call(SIGUSR1);
        assert_eq!(piece(&mut w).1, Outcome::Yield);
        send(&mut w, other, me, SIGUSR1);
        send(&mut w, other, me, SIGTERM);
        assert!(w.cell.threads.make_current(me));
        assert_eq!(w.deliver(), Delivered::Ends(SIGTERM));
    }

    /// The page of its code is gone between two pieces: the handler never
    /// sees the progress as a result, and the call is made afresh.
    #[test]
    fn signals_a_fault_between_two_pieces() {
        let (mut w, me, _) = long_call(SIGSEGV);
        let pc = w.cell.regs().pc;
        assert_eq!(piece(&mut w).1, Outcome::Yield);
        assert_eq!(w.fault(SIGSEGV, Info::default(), None), Delivered::Handler);
        let pid = w.cell.pid;
        assert_eq!(w.call(172, &[]).0, pid.into(), "the handler's call");
        w.call(139, &[]);
        assert_eq!(waiting(&w, me), (Wait::Ready, BUFFER as i64, pc));
        w.services.wanted = false;
        assert_eq!(piece(&mut w).0, LONG as i64);
    }

    /// A `munmap` cut half way: a signal for its thread waits for its end,
    /// also when the kernel goes on with it and not the thread.
    #[test]
    fn signals_and_a_cut_unmapping() {
        const RANGE: u64 = 0x4000_0000;
        let unmap = |w: &mut World| {
            w.cell.regs_mut().pc += 4;
            w.call(215, &[RANGE, 6 << 20])
        };
        let (mut w, me, _) = long_call(SIGUSR1);
        w.map(RANGE, 6 << 20, PageFlags::USER | PageFlags::NO_EXECUTE);
        assert_eq!(unmap(&mut w).1, Outcome::Yield);
        assert_eq!(w.cell.threads.open, me);
        // Not from a thread of the cell, which would wait: from the host.
        let signals = w.cell.signals.as_deref_mut().unwrap();
        assert!(signals.post(SIGUSR1, me, Info::default()).is_ok());
        assert_eq!(w.deliver(), Delivered::Nothing);
        w.abi.go_on(&mut w.cell);
        assert_eq!(w.call(215, &[RANGE, 6 << 20]).1, Outcome::Yield);
        assert_eq!(w.deliver(), Delivered::Nothing);
        assert_eq!(unmap(&mut w), (0, Outcome::Signal));
        assert_eq!(w.deliver(), Delivered::Handler);
    }

    /// A count that no call left, as a forged snapshot has it, moves no
    /// part of a call that counts none.
    #[test]
    fn signals_a_loaded_count_is_no_progress() {
        let (mut w, ..) = long_call(SIGUSR1);
        w.services.wanted = false;
        w.cell.threads.current_mut().done = 3;
        assert_eq!(piece(&mut w).0, LONG as i64);
        assert_eq!(w.services.random, LONG);
        assert_eq!(w.cell.threads.current().done, 0);
    }

    /// A thread woken by something that does not satisfy its call on
    /// descriptors (or new to the scheduler) is to make the call again. A
    /// signal that comes before it does ends the call as if it still waited
    /// in it, so that a `poll` or `pause` whose only signal that was does
    /// not wait for ever; one that comes later ends nothing.
    #[test]
    fn signals_interrupt_a_call_not_made_again_yet() {
        for (threads, restart) in [(1, false), (1, true), (2, false), (2, true)] {
            let flags = if restart { SA_RESTART } else { 0 };
            let mut w = match threads {
                1 => one_thread(),
                _ => two_threads(flags).0,
            };
            handle(&mut w, false, SIGUSR1, flags, 0);
            let pc = read_empty_pipe(&mut w);
            let call = w.cell.regs().pc;
            // It enters its code, but is preempted before the call.
            for ran in [false, true] {
                w.cell.threads.current_mut().wait = Wait::Io { until: None };
                assert!(w.cell.threads.wake_io());
                if ran {
                    assert_eq!(w.deliver(), Delivered::Nothing);
                }
                notify(&mut w, SIGUSR1);
                assert_eq!(w.cell.regs().pc, call, "it does not wait");
                assert_eq!(w.deliver(), Delivered::Handler);
                w.call(139, &[]);
                match restart {
                    true => assert_eq!(w.cell.regs().pc, call, "made again"),
                    false => {
                        let tid = w.cell.threads.current().tid;
                        assert_eq!(waiting(&w, tid), (Wait::Ready, -EINTR, pc));
                        w.cell.regs_mut().pc = call;
                    }
                }
            }
            // Made again, the call is over: the next signal ends nothing.
            w.cell.threads.current_mut().wait = Wait::Io { until: None };
            assert!(w.cell.threads.wake_io());
            assert_eq!(w.deliver(), Delivered::Nothing);
            let pid = w.cell.pid;
            assert_eq!(w.call(172, &[]).0, pid.into());
            let at = w.cell.regs().pc;
            notify(&mut w, SIGUSR1);
            assert_eq!(w.deliver(), Delivered::Handler);
            w.call(139, &[]);
            assert_eq!(w.cell.regs().pc, at, "nothing to end");
        }
    }

    /// A write that moved bytes before it waited, and is woken: a signal that
    /// comes before it goes on ends it with their count, never `EINTR`, and
    /// they are not written twice.
    #[test]
    fn signals_a_woken_call_returns_what_it_moved() {
        for flags in [0, SA_RESTART] {
            let mut w = long_call(SIGUSR1).0;
            handle(&mut w, false, SIGUSR1, flags, 0);
            let pc = read_empty_pipe(&mut w);
            let write = w.cell.regs().gpr[0] + 1;
            w.cell.regs_mut().pc = pc;
            let made = w.call(64, &[write, BUFFER, 0x12000]);
            assert_eq!(made.1, Outcome::Block);
            w.cell.threads.current_mut().wait = Wait::Io { until: None };
            assert!(w.cell.threads.wake_io());
            notify(&mut w, SIGUSR1);
            assert_eq!(w.deliver(), Delivered::Handler);
            w.call(139, &[]);
            let tid = w.cell.threads.current().tid;
            let moved = rhizo_fs::PIPE_CAP as i64;
            assert_eq!(waiting(&w, tid), (Wait::Ready, moved, pc));
            assert_eq!(w.cell.threads.current().done, 0);
        }
    }

    /// A cell without signal state does not note that its thread made its
    /// call again: once it has a handler, no signal ends that call.
    #[test]
    fn signals_end_no_call_from_before_the_handler() {
        let mut w = one_thread();
        read_empty_pipe(&mut w);
        assert!(w.cell.threads.wake_io());
        handle(&mut w, false, SIGUSR1, 0, 0);
        let at = w.cell.regs().pc;
        notify(&mut w, SIGUSR1);
        assert_eq!(w.deliver(), Delivered::Handler);
        w.call(139, &[]);
        assert_eq!(w.cell.regs().pc, at);
    }

    /// The disk answered a thread: no signal ends a call that waited for it.
    #[test]
    fn signals_end_no_call_the_disk_answered() {
        let mut w = two_threads(0).0;
        read_empty_pipe(&mut w);
        let call = w.cell.regs().pc;
        for answered in [true, false] {
            w.cell.threads.current_mut().wait = Wait::Volume;
            if answered {
                assert!(w.abi.disk_answered(&mut w.cell, &mut w.fs));
            }
            notify(&mut w, SIGUSR1);
            assert_eq!(w.deliver(), Delivered::Handler);
            w.call(139, &[]);
            assert_eq!(w.cell.regs().pc, call, "made again");
        }
    }

    /// The host makes the process a thread asked for: a signal that comes
    /// meanwhile, for a handler or to end the cell, waits for its answer.
    #[test]
    fn signals_end_no_fork() {
        for (sig, delivered) in [
            (SIGUSR1, Delivered::Handler),
            (SIGTERM, Delivered::Ends(SIGTERM)),
        ] {
            let (mut w, me, _) = two_threads(0);
            w.services.forks = Some(vec![]);
            let at = w.cell.regs().pc;
            assert_eq!(w.call(CLONE, &[17, 0, 0, 0, 0]).1, Outcome::Block);
            notify(&mut w, sig);
            let t = w.cell.threads.get(me).unwrap();
            assert_eq!((t.wait, t.regs.pc), (Wait::Reply, at - 4));
            assert!(w.abi.replied(&mut w.cell, me, 5));
            assert!(!w.abi.replied(&mut w.cell, me, 6), "it waits no more");
            assert!(!w.abi.replied(&mut w.cell, 99, 6));
            assert!(w.cell.threads.make_current(me));
            assert_eq!((w.cell.regs().gpr[0], w.cell.regs().pc), (5, at));
            assert_eq!(w.deliver(), delivered);
        }
    }

    #[test]
    fn signals_eintr_nanosleep_with_time_left() {
        let (mut w, me, other) = two_threads(SA_RESTART);
        w.poke(DATA, &[10u64.to_le_bytes(), 0u64.to_le_bytes()].concat());
        w.services.clock = 1_000;
        assert_eq!(w.call(NANOSLEEP, &[DATA, DATA + 16]).1, Outcome::Block);
        w.services.clock += 100_000_000;
        send(&mut w, other, me, SIGUSR1);
        assert_eq!(waiting(&w, me).0, Wait::Ready);
        assert_eq!(waiting(&w, me).1, -EINTR, "even with SA_RESTART");
        assert_eq!(word(&w, DATA + 16), 9, "seconds left");
        assert_eq!(word(&w, DATA + 24), 900_000_000);
        // A sleep that ends at its time returns 0, and its record is
        // cleared when it runs.
        assert!(w.cell.threads.make_current(me));
        w.deliver();
        assert_eq!(w.call(NANOSLEEP, &[DATA, 0]).1, Outcome::Block);
        w.services.clock += 10_000_000_000;
        w.cell.threads.next(w.services.clock);
        assert!(w.cell.threads.make_current(me));
        assert_eq!(
            w.cell.threads.current().wait,
            Wait::Ready,
            "woken at its time"
        );
        assert_eq!(w.cell.regs().gpr[0], 0);
        w.deliver();
        let s = w.cell.signals.as_deref().unwrap();
        assert_eq!(s.thread(me).unwrap().blocking, signals::Blocking::None);
    }

    #[test]
    fn signals_futex_wait_eintr() {
        let (mut w, me, other) = two_threads(SA_RESTART);
        w.poke(DATA, &7u32.to_le_bytes());
        assert_eq!(w.call(FUTEX, &[DATA, 128, 7, 0]).1, Outcome::Block);
        send(&mut w, other, me, SIGUSR1);
        assert_eq!(waiting(&w, me).0, Wait::Ready);
        assert_eq!(waiting(&w, me).1, -EINTR);
    }

    #[test]
    fn signals_waits_stay_without_a_signal_for_them() {
        let (mut w, me, other) = two_threads(0);
        // The caller blocks SIGUSR2: blocked for the waiting thread too, it
        // stays pending and the wait goes on.
        w.poke(DATA, &bit(SIGUSR2).to_le_bytes());
        w.call(RT_SIGPROCMASK, &[0, DATA, 0, 8]);
        let pc = read_empty_pipe(&mut w);
        let _ = pc;
        send(&mut w, other, me, SIGUSR2);
        assert!(matches!(waiting(&w, me).0, Wait::Io { .. }));
        // A signal to the cell the caller does not block is the caller's.
        assert!(w.cell.threads.make_current(other));
        assert_eq!(raise(&mut w, false, SIGUSR1), Outcome::Signal);
        assert!(matches!(waiting(&w, me).0, Wait::Io { .. }));
        // One the caller blocks goes to the waiting thread.
        w.poke(DATA, &bit(SIGUSR1).to_le_bytes());
        w.call(RT_SIGPROCMASK, &[0, DATA, 0, 8]);
        w.cell.signals.as_deref_mut().unwrap().pending = 0;
        raise(&mut w, false, SIGUSR1);
        assert_eq!(waiting(&w, me).0, Wait::Ready);
        assert_eq!(waiting(&w, me).1, -EINTR);
    }

    #[test]
    fn signals_sigsuspend_and_pending() {
        for arch in [Arch::Aarch64, Arch::X86_64] {
            let x86 = arch == Arch::X86_64;
            let mut w = with_stack(arch);
            w.services.return_page = Some(w.frame());
            handle(&mut w, x86, SIGUSR1, 0, 0);
            // Blocked, raised: pending, no handler.
            w.poke(DATA, &bit(SIGUSR1).to_le_bytes());
            let mask_call = if x86 { 14 } else { RT_SIGPROCMASK };
            w.call(mask_call, &[0, DATA, 0, 8]);
            assert_eq!(raise(&mut w, x86, SIGUSR1), Outcome::Resume);
            assert_eq!(w.deliver(), Delivered::Nothing);
            // sigsuspend with an empty mask takes it at once.
            w.poke(DATA, &0u64.to_le_bytes());
            let suspend = if x86 { 130 } else { RT_SIGSUSPEND };
            assert_eq!(w.call(suspend, &[DATA, 8]), (-EINTR, Outcome::Signal));
            let tid = w.cell.threads.current().tid;
            assert_eq!(w.deliver(), Delivered::Handler);
            if x86 {
                w.cell.regs_mut().sp += 8;
            }
            w.call(if x86 { 15 } else { 139 }, &[]);
            let s = w.cell.signals.as_deref().unwrap();
            assert_eq!(s.mask(tid), bit(SIGUSR1), "{arch:?}: the mask from before");
            assert_eq!(s.thread(tid).unwrap().saved, None);
            // Nothing pending: it waits, with no deadline.
            assert_eq!(w.call(suspend, &[DATA, 8]).1, Outcome::Block);
            assert_eq!(w.cell.threads.current().wait, Wait::Sleep(u64::MAX));
            assert_eq!(w.call(suspend, &[DATA, 4]).0, -EINVAL);
        }
        // pause (x86_64): the same, with the thread's own mask.
        let mut w = with_stack(Arch::X86_64);
        handle(&mut w, true, SIGUSR1, 0, 0);
        assert_eq!(w.call(34, &[]), (-EINTR, Outcome::Block));
        assert_eq!(w.cell.threads.current().wait, Wait::Sleep(u64::MAX));
    }

    #[test]
    fn signals_sigsuspend_woken_by_another_thread() {
        let (mut w, me, other) = two_threads(0);
        w.poke(DATA, &bit(SIGUSR2).to_le_bytes());
        assert_eq!(w.call(RT_SIGSUSPEND, &[DATA, 8]).1, Outcome::Block);
        send(&mut w, other, me, SIGUSR1);
        assert_eq!(waiting(&w, me).0, Wait::Ready);
        assert_eq!(waiting(&w, me).1, -EINTR);
        assert!(w.cell.threads.make_current(me));
        assert_eq!(w.deliver(), Delivered::Handler);
        w.call(139, &[]);
        let s = w.cell.signals.as_deref().unwrap();
        assert_eq!(s.mask(me), 0, "the mask from before the call");
    }

    #[test]
    fn signals_sigtimedwait() {
        let (mut w, me, other) = two_threads(0);
        handle(&mut w, false, SIGUSR2, 0, 0);
        assert!(w.cell.threads.make_current(me));
        w.poke(DATA, &bit(SIGUSR2).to_le_bytes());
        w.call(RT_SIGPROCMASK, &[0, DATA, 0, 8]);
        // A zero timeout with nothing pending: EAGAIN.
        w.poke(DATA + 0x40, &[0u8; 16]);
        assert_eq!(
            w.call(RT_SIGTIMEDWAIT, &[DATA, DATA + 0x100, DATA + 0x40, 8])
                .0,
            -EAGAIN
        );
        // It waits for SIGUSR2; another thread sends it.
        assert_eq!(
            w.call(RT_SIGTIMEDWAIT, &[DATA, DATA + 0x100, 0, 8]).1,
            Outcome::Block
        );
        assert_eq!(
            send(&mut w, other, me, SIGUSR2),
            Outcome::Resume,
            "no handler"
        );
        assert_eq!(waiting(&w, me).0, Wait::Ready);
        assert_eq!(waiting(&w, me).1, i64::from(SIGUSR2));
        let info = w.peek(DATA + 0x100, 24);
        assert_eq!(
            i32::from_le_bytes(info[..4].try_into().unwrap()),
            i32::from(SIGUSR2)
        );
        assert_eq!(
            i32::from_le_bytes(info[8..12].try_into().unwrap()),
            SI_TKILL
        );
        assert_eq!(
            w.cell.signals.as_deref().unwrap().pending_for(me),
            0,
            "taken"
        );
        assert!(w.cell.threads.make_current(me));
        assert_eq!(w.deliver(), Delivered::Nothing);
        // Already pending: taken at once.
        let pid = w.cell.pid;
        w.call(TGKILL, &[pid.into(), me.into(), SIGUSR2.into()]);
        assert_eq!(
            w.call(RT_SIGTIMEDWAIT, &[DATA, 0, 0, 8]).0,
            i64::from(SIGUSR2)
        );
        // A timeout: EAGAIN when the thread wakes at its time.
        w.poke(
            DATA + 0x40,
            &[1u64.to_le_bytes(), 0u64.to_le_bytes()].concat(),
        );
        assert_eq!(
            w.call(RT_SIGTIMEDWAIT, &[DATA, 0, DATA + 0x40, 8]).1,
            Outcome::Block
        );
        assert_eq!(w.cell.threads.current().regs.gpr[0] as i64, -EAGAIN);
        // A handled signal outside the set ends the wait with EINTR.
        assert_eq!(w.call(RT_SIGTIMEDWAIT, &[DATA, 0, 0, 8]).1, Outcome::Block);
        send(&mut w, other, me, SIGUSR1);
        assert_eq!(waiting(&w, me).1, -EINTR);
    }

    #[test]
    fn signals_ppoll_mask() {
        let (mut w, me, other) = two_threads(0);
        w.poke(DATA, &bit(SIGUSR1).to_le_bytes());
        w.call(RT_SIGPROCMASK, &[0, DATA, 0, 8]);
        assert_eq!(w.call(PIPE2, &[DATA + 0x100, 0]).0, 0);
        let fd = u64::from(u32::from_le_bytes(
            w.peek(DATA + 0x100, 4).try_into().unwrap(),
        ));
        w.poke(
            DATA + 0x200,
            &[fd.to_le_bytes()[..4].to_vec(), vec![1, 0, 0, 0]].concat(),
        );
        w.poke(DATA + 0x300, &0u64.to_le_bytes());
        let pc = w.cell.regs().pc;
        let ppoll = [DATA + 0x200, 1, 0, DATA + 0x300, 8];
        assert_eq!(w.call(PPOLL, &ppoll).1, Outcome::Block);
        w.cell.threads.current_mut().wait = Wait::Io { until: None };
        let s = w.cell.signals.as_deref().unwrap();
        assert_eq!(
            (s.mask(me), s.thread(me).unwrap().saved),
            (0, Some(bit(SIGUSR1)))
        );
        send(&mut w, other, me, SIGUSR1);
        assert_eq!(waiting(&w, me), (Wait::Ready, -EINTR, pc));
        assert!(w.cell.threads.make_current(me));
        assert_eq!(w.deliver(), Delivered::Handler);
        w.call(139, &[]);
        assert_eq!(w.cell.signals.as_deref().unwrap().mask(me), bit(SIGUSR1));
        // Pending and unblocked by the call's mask: EINTR at once.
        w.call(TGKILL, &[w.cell.pid.into(), me.into(), SIGUSR1.into()]);
        assert_eq!(w.call(PPOLL, &ppoll), (-EINTR, Outcome::Signal));
        // A call that does not wait puts the mask back.
        w.deliver();
        w.call(139, &[]);
        assert_eq!(
            w.call(PPOLL, &[DATA + 0x200, 1, DATA + 0x380, DATA + 0x300, 8])
                .0,
            0
        );
        assert_eq!(w.cell.signals.as_deref().unwrap().mask(me), bit(SIGUSR1));
        assert_eq!(
            w.call(PPOLL, &[DATA + 0x200, 1, 0, DATA + 0x300, 4]).0,
            -EINVAL
        );
    }

    /// A root (identifier 5, number 1 in its domain), its child 6 (number
    /// 2) and another root 7, the world calling as cell `caller`.
    fn family(caller: u32) -> World {
        use rhizo_cap::{Actor, Limits, Spec};
        let mut w = World::new(Arch::Aarch64);
        let limits = Limits {
            memory: 1 << 30,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 4,
        };
        let spec = |limits| Spec {
            limits,
            ..Spec::default()
        };
        w.tree.add_root(5, spec(limits), 0).unwrap();
        let half = Limits {
            memory: 1 << 29,
            cells: 1,
            sockets: 8,
            ..limits
        };
        w.tree
            .add_child(6, 5, spec(half), Actor::Host, &|_| Limits::ZERO)
            .unwrap();
        w.tree.add_root(7, Spec::default(), 0).unwrap();
        let node = w.tree.standing(w.tree.get(caller).unwrap());
        (w.cell.id, w.cell.pid, w.cell.domain) = (caller, node.pid.unwrap(), node.domain);
        w
    }

    /// The host grants cell `holder` a handle on cell `on` with `rights`.
    fn handle_on(w: &mut World, holder: u32, on: u32, rights: Rights) {
        let ask = rhizo_cap::Ask {
            rights,
            holder,
            label: rhizo_cap::Label::new(b"peer").unwrap(),
            ..rhizo_cap::Ask::default()
        };
        w.grants
            .grant(
                &w.tree,
                w.net.channels(),
                rhizo_cap::Actor::Host,
                Object::Cell(on),
                ask,
            )
            .unwrap();
    }

    #[test]
    fn signals_kill_reaches_descendants() {
        let mut w = family(5);
        assert_eq!(w.call(KILL, &[2, SIGTERM.into()]).0, 0);
        assert_eq!(w.call(KILL, &[-2i64 as u64, 0]).0, 0, "its group, checked");
        let sent = w.notices.take();
        let want = Notice {
            target: 6,
            tid: 0,
            sig: SIGTERM,
            domain: w.cell.domain,
            info: Info {
                code: SI_USER,
                pid: 1,
                addr: 0,
            },
        };
        assert_eq!(sent, [(want, w.cell.id)]);
        assert!(w.cell.signals.is_none(), "nothing pending on the sender");
        assert_eq!(w.call(TGKILL, &[2, 9, SIGUSR1.into()]).0, 0);
        assert_eq!(w.notices.take()[0].0.tid, 9, "the thread named");
        // No other number reaches a cell, the other root's included.
        assert_eq!(w.call(KILL, &[3, SIGTERM.into()]).0, -ESRCH);
        assert_eq!(w.call(TGKILL, &[3, 1, SIGTERM.into()]).0, -ESRCH);
        assert!(w.notices.take().is_empty());
    }

    #[test]
    fn signals_parent_out_of_reach() {
        let mut w = family(6);
        assert_eq!(w.call(KILL, &[1, SIGTERM.into()]).0, -ESRCH);
        assert_eq!(w.call(KILL, &[1, 0]).0, -ESRCH, "not even its existence");
        handle_on(&mut w, 6, 5, Rights::OBSERVE);
        assert_eq!(
            w.call(KILL, &[1, SIGTERM.into()]).0,
            -EPERM,
            "its entry, without the right"
        );
        handle_on(&mut w, 6, 5, Rights::SIGNAL);
        assert_eq!(
            w.call(KILL, &[1, SIGTERM.into()]).0,
            0,
            "through the signal right"
        );
        assert_eq!(w.notices.take().len(), 1);
    }

    const OPENAT: u64 = 56;
    const WRITE: u64 = 64;
    const PIDFD_SEND_SIGNAL: u64 = 424;
    const O_PATH: u64 = 0o10_000_000;

    /// The host grants cell `holder` a handle on cell `on` with `rights`,
    /// as `/run/rhizo/cell/peer`; returns a descriptor of that entry
    /// opened with `flags`, or the error, and the grant.
    fn entry_on(w: &mut World, holder: u32, on: u32, rights: Rights, flags: u64) -> (i64, u32) {
        handle_on(w, holder, on, rights);
        let g = w.grants.held_by(holder).last().unwrap().0;
        let place = rhizo_fs::Place::Cell(b"peer");
        w.fs.rhizo_put(place, rhizo_fs::Kept::Grant(g)).unwrap();
        w.poke(DATA + 0x800, b"/run/rhizo/cell/peer\0");
        (
            w.call(OPENAT, &[(-100i64) as u64, DATA + 0x800, flags]).0,
            g,
        )
    }

    #[test]
    fn signals_pidfd_through_a_handle() {
        // A child (6) holding a signal-only handle on another domain's root.
        let mut w = family(6);
        let (fd, _) = entry_on(&mut w, 6, 7, Rights::SIGNAL, O_PATH);
        assert!(fd >= 0, "{fd}");
        let fd = fd as u64;
        assert_eq!(w.call(READ, &[fd, DATA, 8]).0, -EBADF);
        assert_eq!(w.call(WRITE, &[fd, DATA, 8]).0, -EBADF);
        let open =
            |w: &mut World, flags| w.call(OPENAT, &[(-100i64) as u64, DATA + 0x800, flags]).0;
        assert_eq!(open(&mut w, 0), -13, "observing needs the observe right");
        assert_eq!(open(&mut w, 1), -13, "input needs the input right");
        assert_eq!(w.call(PIDFD_SEND_SIGNAL, &[fd, 0, 0, 0]).0, 0, "a check");
        assert!(w.notices.take().is_empty());
        let sigterm = u64::from(SIGTERM);
        assert_eq!(w.call(PIDFD_SEND_SIGNAL, &[fd, sigterm, 0, 0]).0, 0);
        let want = Notice {
            target: 7,
            tid: 0,
            sig: SIGTERM,
            domain: w.cell.domain,
            info: Info {
                code: SI_USER,
                pid: 0,
                addr: 0,
            },
        };
        assert_eq!(
            w.notices.take(),
            [(want, w.cell.id)],
            "no number of another domain"
        );
        assert_eq!(
            w.call(PIDFD_SEND_SIGNAL, &[fd, sigterm, DATA, 0]).0,
            -EINVAL
        );
        assert_eq!(w.call(PIDFD_SEND_SIGNAL, &[fd, sigterm, 0, 1]).0, -EINVAL);
        assert_eq!(w.call(PIDFD_SEND_SIGNAL, &[fd, 65, 0, 0]).0, -EINVAL);
        assert_eq!(w.call(PIDFD_SEND_SIGNAL, &[1, sigterm, 0, 0]).0, -EBADF);
        assert_eq!(w.call(PIDFD_SEND_SIGNAL, &[99, sigterm, 0, 0]).0, -EBADF);
        assert!(w.notices.take().is_empty());
    }

    #[test]
    fn signals_pidfd_needs_the_right() {
        let mut w = family(6);
        let (fd, g) = entry_on(&mut w, 6, 5, Rights::OBSERVE, O_PATH);
        assert!(fd >= 0, "an entry without the right opens");
        let sigterm = u64::from(SIGTERM);
        assert_eq!(
            w.call(PIDFD_SEND_SIGNAL, &[fd as u64, sigterm, 0, 0]).0,
            -EPERM
        );
        w.grants
            .revoke(&w.tree, rhizo_cap::Actor::Host, g, &mut |_, _| {})
            .unwrap();
        assert_eq!(
            w.call(PIDFD_SEND_SIGNAL, &[fd as u64, sigterm, 0, 0]).0,
            -ESRCH,
            "its handle gone"
        );
        // Its parent, in its domain, through the right: its own number.
        let mut w = family(6);
        let (fd, _) = entry_on(&mut w, 6, 5, Rights::SIGNAL, O_PATH | 0o2_000_000);
        assert_eq!(w.call(PIDFD_SEND_SIGNAL, &[fd as u64, sigterm, 0, 0]).0, 0);
        assert_eq!(w.notices.take()[0].0.info.pid, 2);
        assert!(w.notices.take().is_empty());
    }

    #[test]
    fn signals_between_cells_bounded() {
        let mut w = family(5);
        for _ in 0..3 {
            assert_eq!(w.call(KILL, &[2, SIGUSR1.into()]).0, 0);
        }
        for _ in 0..signals::RT_QUEUED_MAX {
            assert_eq!(w.call(KILL, &[2, SIGRTMIN.into()]).0, 0);
        }
        assert_eq!(w.call(KILL, &[2, SIGRTMIN.into()]).0, -EAGAIN);
        assert_eq!(
            w.notices.take().len(),
            1 + signals::RT_QUEUED_MAX,
            "coalesced"
        );
    }

    /// A notice wakes a sleeping thread exactly when `notice_wakes` says
    /// so, before it is posted: not ignored, not blocked (SIGKILL always),
    /// and a blocked one a thread waits for in `sigtimedwait`.
    #[test]
    fn signals_notice_wakes_only_what_it_says() {
        let notice = |w: &World, sig| Notice {
            target: w.cell.id,
            tid: 0,
            sig,
            domain: 0,
            info: Info::default(),
        };
        let asleep = |blocked: u64| {
            let (mut w, me, other) = two_threads(0);
            w.poke(DATA, &blocked.to_le_bytes());
            for t in [me, other] {
                assert!(w.cell.threads.make_current(t));
                assert_eq!(w.call(RT_SIGPROCMASK, &[0, DATA, 0, 8]).0, 0);
            }
            assert!(w.cell.threads.make_current(other));
            w.poke(
                DATA + 64,
                &[10u64.to_le_bytes(), 0u64.to_le_bytes()].concat(),
            );
            assert_eq!(w.call(NANOSLEEP, &[DATA + 64, 0]).1, Outcome::Block);
            assert!(w.cell.threads.make_current(me));
            assert_eq!(w.call(NANOSLEEP, &[DATA + 64, 0]).1, Outcome::Block);
            w
        };
        let usr2 = signals::bit(SIGUSR2);
        for (blocked, sig, wakes) in [
            (0, signals::SIGCHLD, false), // ignored by default
            (usr2, SIGUSR2, false),
            (usr2, SIGKILL, true),
            (0, SIGUSR1, true), // its handler
            (0, SIGUSR2, true), // ends the cell
        ] {
            let mut w = asleep(blocked);
            let n = notice(&w, sig);
            assert_eq!(notice_wakes(&w.cell, &n), wakes, "signal {sig}");
            assert_eq!(w.notice(n), wakes, "signal {sig} posted");
        }
        // A blocked signal a thread waits for.
        let mut w = asleep(usr2);
        w.poke(DATA, &usr2.to_le_bytes());
        w.poke(
            DATA + 64,
            &[10u64.to_le_bytes(), 0u64.to_le_bytes()].concat(),
        );
        assert_eq!(
            w.call(RT_SIGTIMEDWAIT, &[DATA, DATA + 128, DATA + 64, 8]).1,
            Outcome::Block
        );
        let n = notice(&w, SIGUSR2);
        assert!(notice_wakes(&w.cell, &n));
        assert!(w.notice(n));
        // An ignored signal a thread waits for without blocking it: the
        // post drops it.
        let mut w = asleep(0);
        w.poke(DATA, &signals::bit(signals::SIGCHLD).to_le_bytes());
        assert_eq!(
            w.call(RT_SIGTIMEDWAIT, &[DATA, DATA + 128, DATA + 64, 8]).1,
            Outcome::Block
        );
        let n = notice(&w, signals::SIGCHLD);
        assert!(!notice_wakes(&w.cell, &n), "dropped");
        assert!(!w.notice(n), "dropped when posted");
        // For a thread the cell does not have, with and without a record.
        for record in [true, false] {
            let (mut w, me, other) = if record {
                two_threads(0)
            } else {
                let mut w = with_stack(Arch::Aarch64);
                let me = w.cell.threads.current().tid;
                let other = w.call(CLONE, &[0x0005_0f00, 0, 0, 0, 0]).0 as u32;
                (w, me, other)
            };
            for t in [other, me] {
                assert!(w.cell.threads.make_current(t));
                if record {
                    assert_eq!(w.call(RT_SIGPROCMASK, &[0, DATA, 0, 8]).0, 0);
                }
                w.poke(
                    DATA + 64,
                    &[10u64.to_le_bytes(), 0u64.to_le_bytes()].concat(),
                );
                assert_eq!(w.call(NANOSLEEP, &[DATA + 64, 0]).1, Outcome::Block);
            }
            assert_eq!(w.cell.signals.is_some(), record);
            let n = Notice {
                tid: 999,
                ..notice(&w, SIGUSR2)
            };
            assert!(!notice_wakes(&w.cell, &n), "no thread 999, record {record}");
            assert!(!w.notice(n), "dropped when posted, record {record}");
            // The same to a thread it has wakes it.
            let n = Notice {
                tid: me,
                ..notice(&w, SIGUSR2)
            };
            assert!(notice_wakes(&w.cell, &n), "thread {me}, record {record}");
            assert!(w.notice(n), "woken when posted, record {record}");
        }
    }

    /// `notice_ends` says which notices end a waiting cell: those whose
    /// delivery, once posted, does.
    #[test]
    fn signals_notice_ends_what_it_says() {
        let usr2 = signals::bit(SIGUSR2);
        let ignore = signals::SIG_IGN;
        // The signal, its action, what the thread blocks, and what it waits
        // for in `rt_sigtimedwait`, if it does.
        for (sig, handler, mask, set, ends) in [
            (SIGTERM, None, 0, None, true),
            (SIGRTMIN, None, 0, None, true),
            (SIGTERM, Some(0x1000), 0, None, false),
            (SIGTERM, Some(ignore), 0, None, false),
            (signals::SIGCHLD, None, 0, None, false),
            (SIGUSR2, None, usr2, None, false),
            (SIGUSR2, None, usr2, Some(usr2), false),
            (SIGUSR2, None, 0, Some(usr2), false),
            (SIGTERM, None, 0, Some(usr2), true),
        ] {
            let mut w = one_thread();
            if let Some(handler) = handler {
                act(&mut w, DATA, handler, 0, 0, 0);
                let r = w.call(RT_SIGACTION, &[sig.into(), DATA, 0, 8]);
                assert_eq!(r.0, 0);
            }
            if mask != 0 {
                w.poke(DATA, &mask.to_le_bytes());
                assert_eq!(w.call(RT_SIGPROCMASK, &[0, DATA, 0, 8]).0, 0);
            }
            w.poke(
                DATA + 64,
                &[10u64.to_le_bytes(), 0u64.to_le_bytes()].concat(),
            );
            let blocked = match set {
                Some(set) => {
                    w.poke(DATA, &set.to_le_bytes());
                    w.call(RT_SIGTIMEDWAIT, &[DATA, DATA + 128, DATA + 64, 8])
                }
                None => w.call(NANOSLEEP, &[DATA + 64, 0]),
            };
            assert_eq!(blocked.1, Outcome::Block);
            let n = Notice {
                target: w.cell.id,
                tid: 0,
                sig,
                domain: 0,
                info: Info::default(),
            };
            let case = (sig, handler, mask, set);
            assert_eq!(notice_ends(&w.cell, &n), ends, "{case:x?}");
            let runs = w.notice(n);
            let delivered = match runs {
                true => w.deliver(),
                false => Delivered::Nothing,
            };
            assert_eq!(delivered == Delivered::Ends(sig), ends, "{case:x?}");
        }
    }

    #[test]
    fn signals_notice_interrupts_a_sleep() {
        let (mut w, me, _) = two_threads(0);
        w.poke(DATA, &[10u64.to_le_bytes(), 0u64.to_le_bytes()].concat());
        assert_eq!(w.call(NANOSLEEP, &[DATA, 0]).1, Outcome::Block);
        assert_eq!(waiting(&w, me).0, Wait::Sleep(10_000_000_000));
        let notice = Notice {
            target: w.cell.id,
            tid: 0,
            sig: SIGUSR1,
            domain: 0,
            info: Info::default(),
        };
        assert!(w.notice(notice), "a thread runs");
        assert_eq!(waiting(&w, me).0, Wait::Ready);
        assert_eq!(waiting(&w, me).1, -EINTR);
        assert!(w.cell.threads.make_current(me));
        assert_eq!(w.deliver(), Delivered::Handler);
        // To a thread it does not have: dropped.
        let gone = Notice { tid: 999, ..notice };
        w.notice(gone);
        assert_eq!(w.cell.signals.as_deref().unwrap().pending_for(me), 0);
    }
}
