//! Signal system calls (change `add-signals`, design D3 and D4) over the
//! cell's signal record (`rhizo_cell::signals`). A call that makes a signal
//! deliverable to the cell returns [`Outcome::Signal`]; the kernel delivers
//! it before the cell's code runs again.

use crate::{Context, EAGAIN, EFAULT, EINVAL, ENOMEM, EPERM, ESRCH, Outcome, Services, put};
use rhizo_cell::signals::{
    self, Action, Info, SIG_DFL, SIG_IGN, SS_DISABLE, Signals, UNBLOCKABLE, bit,
};
use rhizo_cell::space::Frames;
use rhizo_cell::{Cell, USER_END};
use rhizo_hal::PhysicalMemory;
use rhizo_mm::paging::EntryFormat;

pub mod frame;

/// `sa_flags` bits kept (design D3); others are dropped.
pub(crate) const SA_NOCLDSTOP: u64 = 1;
pub(crate) const SA_NOCLDWAIT: u64 = 2;
pub(crate) const SA_SIGINFO: u64 = 4;
pub(crate) const SA_RESTORER: u64 = 0x0400_0000;
pub(crate) const SA_ONSTACK: u64 = 0x0800_0000;
pub(crate) const SA_RESTART: u64 = 0x1000_0000;
pub(crate) const SA_NODEFER: u64 = 0x4000_0000;
pub(crate) const SA_RESETHAND: u64 = 0x8000_0000;
const SA_KEPT: u64 = SA_NOCLDSTOP
    | SA_NOCLDWAIT
    | SA_SIGINFO
    | SA_RESTORER
    | SA_ONSTACK
    | SA_RESTART
    | SA_NODEFER
    | SA_RESETHAND;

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
fn record<'s, F, M, T, A: Frames, S: Services>(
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
fn entry<'s, F, M, T, A: Frames, S: Services>(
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

fn read_u64<F: EntryFormat, M: PhysicalMemory, T, A, S>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
) -> Result<u64, i64> {
    let mut b = [0u8; 8];
    cx.read(addr, &mut b).map_err(|_| -EFAULT)?;
    Ok(u64::from_le_bytes(b))
}

/// `rt_sigaction(sig, act, oldact, sigsetsize)`.
pub(crate) fn rt_sigaction<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Services>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    x86_64: bool,
    a: [u64; 6],
) -> i64 {
    let (sig, act, old, size) = (a[0], a[1], a[2], a[3]);
    if size != SIGSET || !(1..=u64::from(signals::NSIG)).contains(&sig) {
        return -EINVAL;
    }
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
            s.set_action(sig, new);
            0
        }
        Err(e) => e,
    }
}

/// `rt_sigprocmask(how, set, oldset, sigsetsize)` on the calling thread.
pub(crate) fn rt_sigprocmask<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Services>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    a: [u64; 6],
) -> Outcome {
    let result = sigprocmask(cell, cx, a);
    done(cell, result)
}

fn sigprocmask<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Services>(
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
                0
            }
            Err(e) => e,
        },
        _ => 0,
    }
}

/// `rt_sigpending(set, sigsetsize)`: what is pending for the calling
/// thread and blocked by it.
pub(crate) fn rt_sigpending<F: EntryFormat, M: PhysicalMemory, T, A, S>(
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
pub(crate) fn sigaltstack<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Services>(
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

/// Makes `sig` pending on the caller's own cell (`tid` 0) or one of its
/// threads, from the caller: `Ok(())` also when it is ignored or
/// coalesced.
fn post_own<F, M, T, A: Frames, S: Services>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    sig: u8,
    tid: u32,
    code: i32,
) -> Result<(), i64> {
    let ignored = cell
        .signals
        .as_deref()
        .map_or(Action::default(), |s| s.action(sig))
        .ignores(sig);
    if ignored && bit(sig) & UNBLOCKABLE == 0 {
        return Ok(()); // dropped: no record for it
    }
    let info = Info {
        code,
        pid: cell.pid,
        addr: 0,
    };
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

/// A signal number from a call: `Ok(None)` for 0 (a check, nothing sent).
fn signal_number(sig: u64) -> Result<Option<u8>, i64> {
    match sig {
        0 => Ok(None),
        1..=64 => Ok(Some(sig as u8)),
        _ => Err(-EINVAL),
    }
}

/// `kill(pid, sig)`. Only the caller itself is reached so far: its own
/// number, 0 and its negated number (its process group, the cell alone);
/// every other number is `ESRCH` (design D3, D8).
pub(crate) fn kill<F, M, T, A: Frames, S: Services>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    pid: u64,
    sig: u64,
) -> Outcome {
    let pid = pid as i64 as i32;
    let own = pid == 0 || pid.unsigned_abs() == cell.pid;
    let result = match signal_number(sig) {
        Err(e) => e,
        Ok(_) if !own || pid == -1 => -ESRCH,
        Ok(None) => 0,
        Ok(Some(sig)) => post_own(cell, cx, sig, 0, SI_USER).map_or_else(|e| e, |()| 0),
    };
    done(cell, result)
}

/// `tgkill(tgid, tid, sig)` (`tgid` 0 for `tkill`, which names a thread of
/// the caller): a thread of the caller's own cell.
pub(crate) fn tgkill<F, M, T, A: Frames, S: Services>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    tgid: Option<u64>,
    tid: u64,
    sig: u64,
) -> Outcome {
    let (tgid, tid) = (tgid.map(|g| g as i64), tid as i64);
    let result = match signal_number(sig) {
        Err(e) => e,
        Ok(_) if tid <= 0 || tgid.is_some_and(|g| g <= 0) => -EINVAL,
        Ok(_) if tgid.is_some_and(|g| g != i64::from(cell.pid)) => -ESRCH,
        Ok(_) if cell.threads.get(tid as u32).is_none() => -ESRCH,
        Ok(None) => 0,
        Ok(Some(sig)) => post_own(cell, cx, sig, tid as u32, SI_TKILL).map_or_else(|e| e, |()| 0),
    };
    done(cell, result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{DATA, World};
    use crate::{Arch, Outcome};
    use rhizo_cell::signals::{SIGKILL, SIGRTMIN, SIGSTOP, SIGTERM, SIGUSR1, SIGUSR2};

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
}
