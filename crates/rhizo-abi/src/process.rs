//! Calls that make a process (`fork`, `vfork`, `clone` and `clone3` without
//! `CLONE_THREAD`; design D2 and D3 of `add-cell-processes`): what they ask
//! for, which the host serves as it needs the cell tree and the scheduler,
//! and what the thread that asked and the copy of its cell go on as.

use super::threads::*;
use super::*;

/// What a thread asks the process it makes to be like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fork {
    /// The signal its parent gets when it ends, 0 for none.
    pub exit_signal: u8,
    /// Its stack pointer (0: the caller's) and thread pointer (`None`:
    /// the caller's).
    pub sp: u64,
    pub tls: Option<u64>,
    /// Where its number goes in the memory of the parent and in its own.
    pub parent_tid: Option<u64>,
    pub child_tid: Option<u64>,
    /// Cleared and woken when its thread exits; 0 for none.
    pub clear_tid: u64,
    /// The caller waits until it starts another program or ends.
    pub vfork: bool,
    /// Signals the caller catches get their default action in it.
    pub default_signals: bool,
}

impl Fork {
    /// `fork`, and with `vfork` that.
    pub(crate) fn plain(vfork: bool) -> Self {
        Self {
            exit_signal: rhizo_cell::procs::SIGCHLD,
            sp: 0,
            tls: None,
            parent_tid: None,
            child_tid: None,
            clear_tid: 0,
            vfork,
            default_signals: false,
        }
    }

    /// The process `args` ask for, or a negated `errno` (the table of D2).
    fn from_clone(args: CloneArgs) -> Result<Self, i64> {
        const KNOWN: u64 = CLONE_VM
            | CLONE_VFORK
            | CLONE_SETTLS
            | CLONE_PARENT_SETTID
            | CLONE_CHILD_CLEARTID
            | CLONE_CHILD_SETTID
            | CLONE_CLEAR_SIGHAND;
        let has = |flag| args.flags & flag != 0;
        if has(CLONE_VM) && !has(CLONE_VFORK) {
            return Err(-ENOSYS); // a process that shares its parent's memory
        }
        if args.flags & !KNOWN != 0 || args.exit_signal > rhizo_cell::signals::NSIG.into() {
            return Err(-EINVAL);
        }
        if has(CLONE_SETTLS) && args.tls >= LOWER_HALF_END {
            return Err(-EPERM);
        }
        Ok(Self {
            exit_signal: args.exit_signal as u8,
            sp: args.sp,
            tls: has(CLONE_SETTLS).then_some(args.tls),
            parent_tid: has(CLONE_PARENT_SETTID).then_some(args.parent_tid),
            child_tid: has(CLONE_CHILD_SETTID).then_some(args.child_tid),
            clear_tid: if has(CLONE_CHILD_CLEARTID) {
                args.child_tid
            } else {
                0
            },
            vfork: has(CLONE_VFORK),
            default_signals: has(CLONE_CLEAR_SIGHAND),
        })
    }
}

/// The calling thread makes the process of `args`: [`REPLY`], or a negated
/// `errno`.
pub(crate) fn clone_process(cell: &Cell, services: &mut impl Services, args: CloneArgs) -> i64 {
    // Said first, whatever the flags: a library then does without.
    if !services.makes_processes() {
        return -ENOSYS;
    }
    match Fork::from_clone(args) {
        Ok(fork) => ask(cell, services, fork),
        Err(e) => e,
    }
}

/// Writes `number` where a [`Fork`] asked for it in its parent, or in the
/// process. As on Linux, a bad address undoes nothing.
pub fn put_number<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    at: Option<u64>,
    number: u32,
) {
    if let Some(at) = at {
        let _ = cx.write(at, &number.to_le_bytes());
    }
}

/// The calling thread asks the host for `fork`, and waits ([`Wait::Reply`]).
pub(crate) fn ask(cell: &Cell, services: &mut impl Services, fork: Fork) -> i64 {
    if !services.makes_processes() {
        return -ENOSYS;
    }
    match services.fork(cell.id, cell.threads.current().tid, fork) {
        true => REPLY,
        false => -ENOMEM,
    }
}

impl Abi {
    /// The call of thread `tid` that made a process, or was refused it, ends
    /// with `result`: the process's number, or a negated `errno`. `false` if
    /// no such thread waits for it.
    pub fn replied(&self, cell: &mut Cell, tid: u32, result: i64) -> bool {
        let thread = cell.threads.get_mut(tid);
        let Some(t) = thread.filter(|t| t.wait == Wait::Reply) else {
            return false;
        };
        t.regs.pc += self.arch.syscall_len();
        t.regs.gpr[0] = result as u64;
        t.wait = Wait::Ready;
        true
    }

    /// Makes `cell`, a copy of one whose thread `tid` asked for `fork`, that
    /// process, as `number`: only that thread is in it, and its call returns
    /// 0. What is in its memory is the caller's to write
    /// ([`Fork::child_tid`]). `false`, for a cell to give up, if no such
    /// thread waits for it.
    pub fn starts_as(&self, cell: &mut Cell, tid: u32, number: u32, fork: &Fork) -> bool {
        if !self.replied(cell, tid, 0) || !cell.threads.only(tid) {
            return false;
        }
        cell.renumber(number);
        let t = cell.threads.current_mut();
        if fork.sp != 0 {
            t.regs.sp = fork.sp;
        }
        if let Some(tls) = fork.tls {
            t.regs.tls = tls;
        }
        t.clear_tid = fork.clear_tid;
        if let Some(signals) = cell.signals.as_deref_mut() {
            signals.keep_for_process(number);
            if fork.default_signals {
                signals.default_caught();
            }
        }
        true
    }
}
