//! A cell's signal state as plain data (change `add-signals`, design D2):
//! actions, pending sets, the queue of real-time signals and each thread's
//! mask and alternate stack. `rhizo-abi` gives it its system calls and the
//! kernel delivers from it; nothing here knows the ABI, so snapshots encode
//! it as it is.
//!
//! Signal `n` (1 to [`NSIG`]) is bit `n - 1` of a set, as in Linux's
//! `sigset_t`.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use rhizo_hal::index;

use crate::threads::{Thread, Threads, Wait};

/// Number of signals.
pub const NSIG: u8 = 64;
/// Most real-time signals queued on a cell (design D8; `EAGAIN` past it).
pub const RT_QUEUED_MAX: usize = 64;
/// The first real-time signal (`SIGRTMIN` of the kernel).
pub const SIGRTMIN: u8 = 32;

pub const SIGHUP: u8 = 1;
pub const SIGINT: u8 = 2;
pub const SIGQUIT: u8 = 3;
pub const SIGILL: u8 = 4;
pub const SIGTRAP: u8 = 5;
pub const SIGABRT: u8 = 6;
pub const SIGBUS: u8 = 7;
pub const SIGFPE: u8 = 8;
pub const SIGKILL: u8 = 9;
pub const SIGUSR1: u8 = 10;
pub const SIGSEGV: u8 = 11;
pub const SIGUSR2: u8 = 12;
pub const SIGPIPE: u8 = 13;
pub const SIGALRM: u8 = 14;
pub const SIGTERM: u8 = 15;
pub const SIGCHLD: u8 = 17;
pub const SIGCONT: u8 = 18;
pub const SIGSTOP: u8 = 19;
pub const SIGTSTP: u8 = 20;
pub const SIGTTIN: u8 = 21;
pub const SIGTTOU: u8 = 22;
pub const SIGURG: u8 = 23;
pub const SIGWINCH: u8 = 28;

/// `SIG_DFL`, the default action.
pub const SIG_DFL: u64 = 0;
/// `SIG_IGN`, ignore the signal.
pub const SIG_IGN: u64 = 1;

pub const SA_NOCLDSTOP: u64 = 1;
pub const SA_NOCLDWAIT: u64 = 2;
pub const SA_SIGINFO: u64 = 4;
pub const SA_RESTORER: u64 = 0x0400_0000;
pub const SA_ONSTACK: u64 = 0x0800_0000;
pub const SA_RESTART: u64 = 0x1000_0000;
pub const SA_NODEFER: u64 = 0x4000_0000;
pub const SA_RESETHAND: u64 = 0x8000_0000;
/// `sa_flags` bits kept (design D3); others are dropped.
pub const SA_KEPT: u64 = SA_NOCLDSTOP
    | SA_NOCLDWAIT
    | SA_SIGINFO
    | SA_RESTORER
    | SA_ONSTACK
    | SA_RESTART
    | SA_NODEFER
    | SA_RESETHAND;

/// The set holding signal `sig` alone.
pub const fn bit(sig: u8) -> u64 {
    1 << (sig - 1)
}

/// Signals no mask blocks and no action changes.
pub const UNBLOCKABLE: u64 = bit(SIGKILL) | bit(SIGSTOP);

/// Whether `sig` is a signal number (1 to [`NSIG`]).
pub const fn valid(sig: u8) -> bool {
    sig >= 1 && sig <= NSIG
}

/// Whether `sig` is a real-time signal: queued, never coalesced.
pub const fn realtime(sig: u8) -> bool {
    sig >= SIGRTMIN
}

/// Whether the default action of `sig` is to ignore it (design D7): the
/// signals whose Linux default is to ignore, stop or continue; every other
/// one ends the cell.
pub const fn ignored_by_default(sig: u8) -> bool {
    matches!(
        sig,
        SIGCHLD | SIGCONT | SIGSTOP | SIGTSTP | SIGTTIN | SIGTTOU | SIGURG | SIGWINCH
    )
}

/// What a signal does when delivered (Linux's `struct kernel_sigaction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Action {
    /// `SIG_DFL`, `SIG_IGN` or the handler's address.
    pub handler: u64,
    /// `SA_*` flags.
    pub flags: u64,
    /// Where the handler returns (`SA_RESTORER`), 0 for none.
    pub restorer: u64,
    /// Signals blocked while the handler runs.
    pub mask: u64,
}

impl Action {
    /// Whether delivering `sig` with this action does nothing.
    pub const fn ignores(&self, sig: u8) -> bool {
        self.handler == SIG_IGN || (self.handler == SIG_DFL && ignored_by_default(sig))
    }
}

/// What `siginfo_t` says of one signal besides its number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Info {
    /// `si_code`.
    pub code: i32,
    /// `si_pid`: the sender's number in the target's domain, 0 otherwise.
    pub pid: u32,
    /// `si_addr` of a fault, or `si_value` of a queued signal.
    pub addr: u64,
}

/// A real-time signal waiting with its information.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Queued {
    pub sig: u8,
    /// The thread it was sent to, 0 for the cell.
    pub tid: u32,
    pub info: Info,
}

/// An alternate signal stack (`stack_t`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AltStack {
    pub sp: u64,
    /// `SS_DISABLE` when there is none.
    pub flags: u32,
    pub size: u64,
}

/// `SS_DISABLE`.
pub const SS_DISABLE: u32 = 2;

/// The call a thread waits in when a signal can end it in a way of its
/// own (design D6); other waits are interrupted by their [`Wait`] kind.
///
/// [`Wait`]: crate::threads::Wait
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Blocking {
    /// None of these.
    #[default]
    None,
    /// `nanosleep` or `clock_nanosleep`: where the remaining time goes (0:
    /// nowhere).
    Sleep { remaining: u64 },
    /// `rt_sigsuspend` or `pause`.
    Suspend,
    /// `rt_sigtimedwait` for `set`, its `siginfo_t` at `info` (0: none).
    TimedWait { set: u64, info: u64 },
    /// A call on descriptors that a restored cell's or a copy's thread has
    /// not made again yet: a handler that runs first ends it.
    Again,
}

/// One thread's signal entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadSignals {
    pub tid: u32,
    /// Signals it blocks.
    pub mask: u64,
    /// Signals sent to it alone (`tgkill`, `tkill`, faults, `SIGPIPE`).
    pub pending: u64,
    pub stack: AltStack,
    /// The mask to put back after a call that waits with a mask of its own
    /// (`rt_sigsuspend`, `ppoll`, `pselect6`, `epoll_pwait`).
    pub saved: Option<u64>,
    pub blocking: Blocking,
}

impl ThreadSignals {
    /// The entry of a thread that never touched signals.
    pub const fn new(tid: u32) -> Self {
        Self {
            tid,
            mask: 0,
            pending: 0,
            stack: AltStack {
                sp: 0,
                flags: SS_DISABLE,
                size: 0,
            },
            saved: None,
            blocking: Blocking::None,
        }
    }
}

/// Why a signal could not be made pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Full {
    /// The cell already queues [`RT_QUEUED_MAX`] real-time signals.
    Queue,
}

/// A cell's signal state (design D2). A cell that never uses signals has
/// none (`Cell::signals` is `None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signals {
    /// The action of each signal, changed by [`set_action`](Self::set_action).
    pub actions: [Action; NSIG as usize],
    /// Standard signals sent to the cell.
    pub pending: u64,
    /// The information of each pending standard signal, sent to the cell
    /// or to one of its threads (the last one sent).
    pub infos: [Info; SIGRTMIN as usize - 1],
    /// Real-time signals, in the order sent.
    pub queued: Vec<Queued>,
    /// Entries of the threads that touched signals.
    pub threads: Vec<ThreadSignals>,
    /// `ITIMER_REAL`'s interval in nanoseconds, 0 for a timer that fires
    /// once. Its deadline is `Threads::alarm`.
    pub interval: u64,
}

impl Default for Signals {
    fn default() -> Self {
        Self::new()
    }
}

impl Signals {
    /// Kernel memory the record takes with no thread entry and no queued
    /// signal, counted against the cell's memory.
    pub const BYTES: u64 = size_of::<Self>() as u64;
    /// Kernel memory each thread entry adds.
    pub const THREAD_BYTES: u64 = size_of::<ThreadSignals>() as u64;
    /// Kernel memory each queued real-time signal adds.
    pub const QUEUED_BYTES: u64 = size_of::<Queued>() as u64;

    /// Every action the default, nothing pending.
    pub fn new() -> Self {
        Self {
            actions: [Action::default(); NSIG as usize],
            pending: 0,
            infos: [Info::default(); SIGRTMIN as usize - 1],
            queued: Vec::new(),
            threads: Vec::new(),
            interval: 0,
        }
    }

    /// A new record on the heap.
    pub fn boxed() -> Box<Self> {
        Box::new(Self::new())
    }

    /// Leaves in the record, a copy of a cell's for a copy of the cell, what
    /// the copy keeps (design D11): the signals sent and not yet delivered
    /// went to one cell and stay with it, their senders' information too.
    pub fn keep_for_copy(&mut self) {
        // Every field named: a new one is decided here.
        let Self {
            actions: _,
            pending,
            infos,
            queued,
            threads,
            interval: _,
        } = self;
        *pending = 0;
        *infos = [Info::default(); SIGRTMIN as usize - 1];
        *queued = Vec::new();
        for t in threads {
            let ThreadSignals {
                tid: _,
                mask: _,
                pending,
                stack: _,
                saved: _,
                blocking: _,
            } = t;
            *pending = 0;
        }
    }

    /// Marks those of `threads` that wait on descriptors, in a cell new to
    /// the scheduler (restored, or a copy): it makes them runnable, to make
    /// their calls again, and a signal that comes before they do must end
    /// those calls all the same. `false`, marking none, without memory for
    /// the marks ([`marks_room`](Self::marks_room)): the cell would wait for
    /// a signal that already came, so the caller makes none.
    #[must_use]
    pub fn calls_again(&mut self, threads: &Threads) -> bool {
        let waits = |t: &&Thread| matches!(t.wait, Wait::Io { .. });
        let mut waiting = Vec::new();
        let count = threads.iter().filter(waits).count();
        if waiting.try_reserve_exact(count).is_err()
            || self.threads.try_reserve_exact(count).is_err()
        {
            return false;
        }
        // Sorted, not each looked up in the other: that would be quadratic.
        waiting.extend(threads.iter().filter(waits).map(|t| (t.tid, true)));
        waiting.sort_unstable();
        for t in &mut self.threads {
            if let Ok(i) = waiting.binary_search_by_key(&t.tid, |w| w.0) {
                t.blocking = Blocking::Again;
                waiting[i].1 = false; // it has an entry
            }
        }
        for &(tid, _) in waiting.iter().filter(|w| w.1) {
            self.threads.push(ThreadSignals {
                blocking: Blocking::Again,
                ..ThreadSignals::new(tid)
            });
        }
        true
    }

    /// The bytes [`calls_again`](Self::calls_again) asks for at most, in a
    /// cell of `threads`: their entries, moved to where all fit, and a list
    /// of them.
    pub fn marks_room(threads: usize) -> u64 {
        threads as u64 * (2 * Self::THREAD_BYTES + 8)
    }

    /// Forgets the senders `keeps` does not name, as those of another domain
    /// are not shown (0): a sender's number means a cell only in the domain
    /// it was sent in, and in another it may be some other cell's.
    pub fn forget_senders(&mut self, keeps: impl Fn(u32) -> bool) {
        let queued = self.queued.iter_mut().map(|q| &mut q.info);
        for info in self.infos.iter_mut().chain(queued) {
            if !keeps(info.pid) {
                info.pid = 0;
            }
        }
    }

    /// Kernel memory the record takes now.
    pub fn bytes(&self) -> u64 {
        Self::BYTES
            + self.threads.len() as u64 * Self::THREAD_BYTES
            + self.queued.len() as u64 * Self::QUEUED_BYTES
    }

    /// The action of `sig` (a valid number).
    pub fn action(&self, sig: u8) -> Action {
        *index::get(&self.actions, usize::from(sig - 1)).expect("a valid number")
    }

    /// Sets the action of `sig`; returns the old one. `None` for `SIGKILL`,
    /// `SIGSTOP` and numbers outside 1 to [`NSIG`].
    pub fn set_action(&mut self, sig: u8, action: Action) -> Option<Action> {
        if !valid(sig) || bit(sig) & UNBLOCKABLE != 0 {
            return None;
        }
        let slot = index::get_mut(&mut self.actions, usize::from(sig - 1))?;
        let old = *slot;
        *slot = Action {
            mask: action.mask & !UNBLOCKABLE,
            ..action
        };
        // An action that now ignores drops what is pending of it, as on
        // Linux.
        if slot.ignores(sig) {
            self.discard(sig);
        }
        Some(old)
    }

    /// The signals whose action is to ignore them, those no block can hold
    /// excepted.
    pub fn ignored(&self) -> u64 {
        (1..=NSIG)
            .filter(|&sig| self.action(sig).ignores(sig))
            .fold(0, |set, sig| set | bit(sig))
            & !UNBLOCKABLE
    }

    /// Whether `sig`, sent to the cell (`tid` 0) or to thread `tid`, is
    /// dropped on arrival: ignored, and no block holds it (see
    /// [`post`](Self::post)).
    pub fn drops(&self, sig: u8, tid: u32) -> bool {
        let blocked = if tid == 0 {
            self.blocked_by_any()
        } else {
            self.mask(tid)
        };
        self.action(sig).ignores(sig) && bit(sig) & (UNBLOCKABLE | blocked) == 0
    }

    /// The signals some thread of the cell blocks.
    fn blocked_by_any(&self) -> u64 {
        self.threads.iter().fold(0, |set, t| set | t.mask)
    }

    /// Drops what is pending and ignored that thread `tid` no longer
    /// blocks: its own, and the cell's that no thread blocks (an ignored
    /// signal is kept only while a block holds it, as on Linux). Returns
    /// how many real-time signals it dropped.
    pub fn drop_ignored(&mut self, tid: u32) -> usize {
        if self.pending == 0
            && self.queued.is_empty()
            && self.threads.iter().all(|t| t.pending == 0)
        {
            return 0;
        }
        let ignored = self.ignored();
        let (own, any) = (self.mask(tid), self.blocked_by_any());
        self.pending &= !(ignored & !any);
        if let Some(t) = self.threads.iter_mut().find(|t| t.tid == tid) {
            t.pending &= !(ignored & !own);
        }
        let before = self.queued.len();
        self.queued.retain(|q| {
            let blocked = if q.tid == 0 {
                any
            } else if q.tid == tid {
                own
            } else {
                u64::MAX
            };
            bit(q.sig) & ignored & !blocked == 0
        });
        before - self.queued.len()
    }

    /// Drops every pending `sig`, of the cell and of its threads.
    fn discard(&mut self, sig: u8) {
        self.pending &= !bit(sig);
        for t in &mut self.threads {
            t.pending &= !bit(sig);
        }
        self.queued.retain(|q| q.sig != sig);
    }

    /// The entry of thread `tid`, if it has one.
    pub fn thread(&self, tid: u32) -> Option<&ThreadSignals> {
        self.threads.iter().find(|t| t.tid == tid)
    }

    /// The mask of thread `tid` (0 without an entry).
    pub fn mask(&self, tid: u32) -> u64 {
        self.thread(tid).map_or(0, |t| t.mask)
    }

    /// The entry of thread `tid`, made if it has none (the caller counts
    /// [`THREAD_BYTES`](Self::THREAD_BYTES) for it).
    pub fn thread_mut(&mut self, tid: u32) -> &mut ThreadSignals {
        let i = match self.threads.iter().position(|t| t.tid == tid) {
            Some(i) => i,
            None => {
                self.threads.push(ThreadSignals::new(tid));
                self.threads.len() - 1
            }
        };
        &mut self.threads[i]
    }

    /// Thread `old` is now `new`: its entry and the real-time signals
    /// queued for it alone follow it.
    pub fn renumber(&mut self, old: u32, new: u32) {
        for t in self.threads.iter_mut().filter(|t| t.tid == old) {
            t.tid = new;
        }
        for q in self.queued.iter_mut().filter(|q| q.tid == old) {
            q.tid = new;
        }
    }

    /// Drops the entry of a thread that exited, and the real-time signals
    /// queued for it alone (lost with it, as on Linux), and the cell's
    /// ignored ones only its block held; returns the kernel memory this
    /// frees.
    pub fn remove_thread(&mut self, tid: u32) -> u64 {
        let before = self.bytes();
        self.threads.retain(|t| t.tid != tid);
        self.queued.retain(|q| q.tid != tid);
        self.drop_ignored(tid);
        before - self.bytes()
    }

    /// Makes `sig` pending on the cell (`tid` 0) or on thread `tid`, with
    /// `info`. Standard signals coalesce: one already pending stays, with
    /// the newer information. Ignored signals are dropped unless blocked,
    /// as on Linux: by thread `tid`, or for the cell by any of its threads
    /// (see [`drop_ignored`](Self::drop_ignored)). Returns whether a signal
    /// was added (`Ok(false)`: ignored or coalesced).
    pub fn post(&mut self, sig: u8, tid: u32, info: Info) -> Result<bool, Full> {
        debug_assert!(valid(sig));
        if self.drops(sig, tid) {
            return Ok(false);
        }
        if realtime(sig) {
            if self.queued.len() >= RT_QUEUED_MAX {
                return Err(Full::Queue);
            }
            self.queued.push(Queued { sig, tid, info });
            return Ok(true);
        }
        self.infos[usize::from(sig - 1)] = info;
        let set = if tid == 0 {
            &mut self.pending
        } else {
            &mut self.thread_mut(tid).pending
        };
        let new = *set & bit(sig) == 0;
        *set |= bit(sig);
        Ok(new)
    }

    /// The signals pending for thread `tid`: its own and the cell's,
    /// blocked ones included (what `rt_sigpending` reports before masking).
    pub fn pending_for(&self, tid: u32) -> u64 {
        let own = self.thread(tid).map_or(0, |t| t.pending);
        let queued = self
            .queued
            .iter()
            .filter(|q| q.tid == 0 || q.tid == tid)
            .fold(0, |s, q| s | bit(q.sig));
        self.pending | own | queued
    }

    /// The lowest signal thread `tid` can take now (pending for it and not
    /// blocked), if any.
    pub fn deliverable(&self, tid: u32) -> Option<u8> {
        let mut set = self.pending_for(tid) & !(self.mask(tid) & !UNBLOCKABLE);
        // An ignored one pending is one a block held: it waits to be
        // dropped ([`drop_ignored`](Self::drop_ignored)), and wakes nothing.
        while set != 0 {
            let sig = set.trailing_zeros() as u8 + 1;
            if bit(sig) & UNBLOCKABLE != 0 || !self.action(sig).ignores(sig) {
                return Some(sig);
            }
            set &= set - 1;
        }
        None
    }

    /// The lowest signal thread `tid` can take now that ends the cell, if any.
    pub fn fatal(&self, tid: u32) -> Option<u8> {
        let set = self.pending_for(tid) & !(self.mask(tid) & !UNBLOCKABLE);
        (1..=64).find(|&sig| {
            let action = self.action(sig);
            set & bit(sig) != 0 && action.handler == SIG_DFL && !action.ignores(sig)
        })
    }

    /// Takes pending `sig` for thread `tid`: its own first, then the
    /// cell's; returns its information, `None` if it is not pending for it.
    pub fn take(&mut self, tid: u32, sig: u8) -> Option<Info> {
        if realtime(sig) {
            let i = self
                .queued
                .iter()
                .position(|q| q.sig == sig && (q.tid == 0 || q.tid == tid))?;
            return Some(self.queued.remove(i).info);
        }
        let own = self
            .threads
            .iter_mut()
            .find(|t| t.tid == tid && t.pending & bit(sig) != 0);
        if let Some(t) = own {
            t.pending &= !bit(sig);
        } else if self.pending & bit(sig) != 0 {
            self.pending &= !bit(sig);
        } else {
            return None;
        }
        Some(self.infos[usize::from(sig - 1)])
    }

    /// The thread a signal sent to the cell goes to (design D4): `current`
    /// if it does not block `sig`, else the first of `order` that does not;
    /// `None` if they all block it.
    pub fn choose(&self, sig: u8, current: u32, order: impl Iterator<Item = u32>) -> Option<u32> {
        let free = |tid: u32| self.mask(tid) & bit(sig) & !UNBLOCKABLE == 0;
        if free(current) {
            return Some(current);
        }
        order.into_iter().find(|&t| free(t))
    }

    /// Whether the record holds nothing a default record does not: no
    /// action changed, nothing pending, no thread entry, no timer interval.
    pub fn is_default(&self) -> bool {
        *self == Self::new()
    }
}

/// Most notices one domain's cells may have waiting for the host at once
/// (design D8; `EAGAIN` past it): one domain never uses up another's room.
pub const DOMAIN_NOTICES_MAX: usize = 1024;

/// Most notices naming a thread, or carrying a real-time signal, waiting
/// or held per target (design D8): their thread numbers come from the
/// sender, so they do not coalesce away.
pub const DIRECTED_MAX: usize = RT_QUEUED_MAX;

/// A signal one cell sent another, waiting for the host to post it into
/// the target's record (design D8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Notice {
    /// The target's identifier in the cell tree.
    pub target: u32,
    /// The thread it was sent to, 0 for the cell.
    pub tid: u32,
    pub sig: u8,
    /// The sender's domain, which the table's room is shared by.
    pub domain: u32,
    pub info: Info,
}

impl Notice {
    /// Whether it names a thread or carries a real-time signal: bounded
    /// per target rather than coalesced away.
    fn directed(&self) -> bool {
        self.tid != 0 || realtime(self.sig)
    }

    /// Whether `self` and `n` are the same standard signal for the same
    /// target and thread, which coalesce.
    fn same(&self, n: &Notice) -> bool {
        !realtime(n.sig) && (self.target, self.tid, self.sig) == (n.target, n.tid, n.sig)
    }
}

/// The notices between cells waiting for the host, bounded (design D8): a
/// standard signal already waiting for the same target and thread
/// coalesces with it, at most [`DIRECTED_MAX`] naming a thread or
/// real-time wait per target, and at most [`DOMAIN_NOTICES_MAX`] per
/// sending domain.
#[derive(Debug, Default)]
pub struct Notices(Vec<Notice>);

impl Notices {
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// Files `n`; `Err(Full::Queue)` past a bound, or with no room left in
    /// the heap for it.
    pub fn push(&mut self, n: Notice) -> Result<(), Full> {
        if let Some(m) = self.0.iter_mut().find(|m| m.same(&n)) {
            m.info = n.info;
            return Ok(());
        }
        let directed = || {
            self.0
                .iter()
                .filter(|m| m.target == n.target && m.directed())
                .count()
        };
        if n.directed() && directed() >= DIRECTED_MAX {
            return Err(Full::Queue);
        }
        if self.0.iter().filter(|m| m.domain == n.domain).count() >= DOMAIN_NOTICES_MAX {
            return Err(Full::Queue);
        }
        self.0.try_reserve(1).map_err(|_| Full::Queue)?;
        self.0.push(n);
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether a notice waits for `target`.
    pub fn holds(&self, target: u32) -> bool {
        self.0.iter().any(|n| n.target == target)
    }

    /// The oldest notice waiting for `target`, taken out.
    pub fn take_first(&mut self, target: u32) -> Option<Notice> {
        let at = self.0.iter().position(|n| n.target == target)?;
        Some(self.0.remove(at))
    }

    /// Drops every notice waiting for `target`.
    pub fn forget(&mut self, target: u32) {
        self.0.retain(|n| n.target != target);
    }

    /// The notices waiting for `old` name `new`, a resumed cell's new
    /// identifier: filed again for it within the bounds, coalescing with
    /// any already waiting for `new`.
    pub fn retarget(&mut self, old: u32, new: u32) {
        let (moved, kept) = core::mem::take(&mut self.0)
            .into_iter()
            .partition::<Vec<_>, _>(|n| n.target == old);
        self.0 = kept;
        for n in moved {
            let _ = self.push(Notice { target: new, ..n });
        }
    }

    /// Every notice waiting, oldest first; none wait after.
    pub fn take(&mut self) -> Vec<Notice> {
        core::mem::take(&mut self.0)
    }
}

/// Standard signals sent to suspended cells, each held for its target's
/// resume (design D8): per target, those to the cell coalesce by signal
/// (at most 31) and at most [`DIRECTED_MAX`] naming a thread, coalesced by
/// thread and signal, the next ones dropped as real-time ones are.
#[derive(Debug, Default)]
pub struct Held(BTreeMap<u32, Vec<Notice>>);

impl Held {
    pub const fn new() -> Self {
        Self(BTreeMap::new())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Holds `n` for its target; `false` if it is dropped (real-time, or
    /// past the bound of those naming a thread).
    pub fn hold(&mut self, n: Notice) -> bool {
        if realtime(n.sig) {
            return false;
        }
        let held = self.0.entry(n.target).or_default();
        if let Some(m) = held.iter_mut().find(|m| m.same(&n)) {
            m.info = n.info;
            return true;
        }
        if n.tid != 0 && held.iter().filter(|m| m.tid != 0).count() >= DIRECTED_MAX {
            return false;
        }
        held.push(n);
        true
    }

    /// The signals held for `target`, oldest first.
    pub fn of(&self, target: u32) -> &[Notice] {
        self.0.get(&target).map_or(&[], Vec::as_slice)
    }

    /// The signals held for `target`, oldest first; none are held after.
    pub fn take(&mut self, target: u32) -> Vec<Notice> {
        self.0.remove(&target).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(pid: u32) -> Info {
        Info {
            code: 0,
            pid,
            addr: 0,
        }
    }

    fn handler() -> Action {
        Action {
            handler: 0x40_1000,
            ..Action::default()
        }
    }

    #[test]
    fn signals_standard_ones_coalesce() {
        let mut s = Signals::new();
        s.set_action(SIGUSR1, handler()).unwrap();
        assert_eq!(s.post(SIGUSR1, 0, from(3)), Ok(true));
        assert_eq!(s.post(SIGUSR1, 0, from(4)), Ok(false), "coalesced");
        assert_eq!(s.post(SIGUSR1, 0, from(5)), Ok(false));
        assert_eq!(s.take(1, SIGUSR1), Some(from(5)), "the newest information");
        assert_eq!(s.take(1, SIGUSR1), None, "once");
    }

    /// Senders of another domain have no number in this one.
    #[test]
    fn signals_forget_senders_of_another_domain() {
        let mut s = Signals::new();
        for (sig, pid) in [
            (SIGUSR1, 3),
            (SIGTERM, 4),
            (SIGRTMIN, 3),
            (SIGRTMIN, 5),
            (SIGRTMIN, 6),
        ] {
            assert_eq!(s.post(sig, 0, from(pid)), Ok(true));
        }
        s.forget_senders(|pid| pid == 3 || pid == 5);
        assert_eq!(s.take(1, SIGUSR1), Some(from(3)));
        assert_eq!(s.take(1, SIGTERM), Some(from(0)));
        for pid in [3, 5, 0] {
            assert_eq!(s.take(1, SIGRTMIN), Some(from(pid)));
        }
    }

    #[test]
    fn signals_realtime_queue_is_bounded() {
        let mut s = Signals::new();
        for i in 0..RT_QUEUED_MAX {
            assert_eq!(
                s.post(SIGRTMIN + (i % 8) as u8, 0, from(i as u32)),
                Ok(true)
            );
        }
        assert_eq!(s.post(SIGRTMIN, 0, from(99)), Err(Full::Queue));
        assert_eq!(
            s.bytes(),
            Signals::BYTES + RT_QUEUED_MAX as u64 * Signals::QUEUED_BYTES
        );
        // Queued in order, each with its own information.
        assert_eq!(s.take(1, SIGRTMIN), Some(from(0)));
        assert_eq!(s.take(1, SIGRTMIN), Some(from(8)));
        assert_eq!(s.post(SIGRTMIN, 0, from(99)), Ok(true), "room again");
    }

    #[test]
    fn signals_kill_and_stop_keep_their_action_and_are_never_blocked() {
        let mut s = Signals::new();
        assert_eq!(s.set_action(SIGKILL, handler()), None);
        assert_eq!(s.set_action(SIGSTOP, handler()), None);
        assert_eq!(s.set_action(0, handler()), None);
        assert_eq!(s.set_action(65, handler()), None);
        s.thread_mut(1).mask = u64::MAX;
        s.post(SIGKILL, 0, from(0)).unwrap();
        assert_eq!(s.deliverable(1), Some(SIGKILL));
        let old = s.set_action(
            SIGUSR1,
            Action {
                mask: u64::MAX,
                ..handler()
            },
        );
        assert_eq!(old, Some(Action::default()));
        assert_eq!(s.action(SIGUSR1).mask, !UNBLOCKABLE);
    }

    #[test]
    fn signals_ignored_ones_are_dropped() {
        let mut s = Signals::new();
        assert_eq!(s.post(SIGCHLD, 0, from(1)), Ok(false), "ignored by default");
        s.thread_mut(1).mask = bit(SIGUSR1);
        s.post(SIGUSR1, 0, from(1)).unwrap();
        assert_eq!(s.deliverable(1), None, "blocked");
        assert_eq!(s.pending_for(1), bit(SIGUSR1));
        s.set_action(
            SIGUSR1,
            Action {
                handler: SIG_IGN,
                ..Action::default()
            },
        );
        assert_eq!(s.pending_for(1), 0, "ignoring drops it");
    }

    /// A blocked signal is kept although its action ignores it, as on
    /// Linux, for `sigwait` and its kin to take (a supervisor blocking
    /// `SIGCHLD`); unblocked while still ignored, it is dropped and is
    /// never deliverable meanwhile; an action that ignores drops it too.
    #[test]
    fn signals_blocked_ignored_ones_are_kept() {
        let mut s = Signals::new();
        s.thread_mut(1).mask = bit(SIGCHLD) | bit(SIGRTMIN);
        assert_eq!(s.post(SIGCHLD, 0, from(1)), Ok(true), "blocked: kept");
        assert_eq!(s.pending_for(1), bit(SIGCHLD));
        assert_eq!(s.deliverable(1), None);
        assert_eq!(s.take(1, SIGCHLD), Some(from(1)), "sigwait takes it");
        // Directed to a thread, by that thread's mask alone.
        assert_eq!(
            s.post(SIGCHLD, 2, from(1)),
            Ok(false),
            "thread 2 does not block it"
        );
        assert_eq!(s.post(SIGCHLD, 1, from(1)), Ok(true));
        // Unblocked while ignored: dropped, waking nothing before.
        s.post(SIGCHLD, 0, from(1)).unwrap();
        s.thread_mut(1).mask = 0;
        assert_eq!(s.deliverable(1), None, "ignored: nothing to deliver");
        assert_eq!(s.drop_ignored(1), 0);
        assert_eq!(s.pending_for(1), 0, "dropped once unblocked");
        // A real-time one under SIG_IGN, the same; the count gives its room back.
        let ignore = Action {
            handler: SIG_IGN,
            ..Action::default()
        };
        s.set_action(SIGRTMIN, ignore).unwrap();
        s.thread_mut(1).mask = bit(SIGRTMIN);
        assert_eq!(s.post(SIGRTMIN, 0, from(1)), Ok(true));
        s.thread_mut(1).mask = 0;
        assert_eq!(s.drop_ignored(1), 1);
        assert!(s.queued.is_empty());
        // While another thread still blocks a signal of the cell, it stays.
        s.thread_mut(1).mask = bit(SIGCHLD);
        s.thread_mut(2).mask = bit(SIGCHLD);
        s.post(SIGCHLD, 0, from(1)).unwrap();
        s.thread_mut(1).mask = 0;
        assert_eq!(s.drop_ignored(1), 0);
        assert_eq!(s.pending_for(2), bit(SIGCHLD), "thread 2 holds it");
        // Setting an action that ignores drops it.
        s.set_action(SIGCHLD, ignore).unwrap();
        assert_eq!(s.pending_for(2), 0);
    }

    #[test]
    fn signals_thread_directed_ones_reach_their_thread_only() {
        let mut s = Signals::new();
        s.set_action(SIGUSR2, handler()).unwrap();
        s.post(SIGUSR2, 7, from(1)).unwrap();
        assert_eq!(s.deliverable(8), None);
        assert_eq!(s.deliverable(7), Some(SIGUSR2));
        assert_eq!(s.take(8, SIGUSR2), None);
        assert!(s.take(7, SIGUSR2).is_some());
        // The lowest number first.
        s.post(SIGTERM, 0, from(1)).unwrap();
        s.post(SIGUSR2, 0, from(1)).unwrap();
        assert_eq!(s.deliverable(7), Some(SIGUSR2));
    }

    #[test]
    fn signals_go_to_a_thread_that_does_not_block_them() {
        let mut s = Signals::new();
        s.thread_mut(1).mask = bit(SIGUSR1);
        s.thread_mut(2).mask = bit(SIGUSR1);
        assert_eq!(s.choose(SIGUSR1, 1, [2, 3].into_iter()), Some(3));
        assert_eq!(s.choose(SIGUSR2, 1, [2, 3].into_iter()), Some(1));
        assert_eq!(s.choose(SIGUSR1, 1, [2].into_iter()), None);
        assert_eq!(s.choose(SIGKILL, 1, [2].into_iter()), Some(1));
    }

    #[test]
    fn signals_sent_to_a_cell_are_not_its_copys() {
        let mut s = Signals::new();
        let handled = Action {
            handler: 0x40_0000,
            ..Action::default()
        };
        s.set_action(SIGUSR1, handled).unwrap();
        s.interval = 7;
        s.thread_mut(4).mask = bit(SIGUSR2);
        let kept = s.clone();
        s.post(SIGUSR1, 0, from(1)).unwrap();
        s.post(SIGUSR2, 4, from(2)).unwrap();
        s.post(SIGRTMIN, 4, from(3)).unwrap();
        s.keep_for_copy();
        assert_eq!(s, kept, "actions, masks and the interval only");
    }

    #[test]
    fn signals_record_grows_with_its_threads() {
        let mut s = Signals::new();
        assert!(s.is_default());
        s.thread_mut(4).mask = 1;
        s.thread_mut(4).mask |= 2;
        assert_eq!(s.bytes(), Signals::BYTES + Signals::THREAD_BYTES);
        s.post(SIGRTMIN, 4, from(1)).unwrap();
        assert_eq!(
            s.remove_thread(4),
            Signals::THREAD_BYTES + Signals::QUEUED_BYTES
        );
        assert_eq!(
            s.bytes(),
            Signals::BYTES,
            "its entry and queued signal gone"
        );
        assert_eq!(s.remove_thread(4), 0);
    }

    /// An ignored signal of the cell that only an exiting thread blocked
    /// goes with it, its room given back; one another thread blocks stays.
    #[test]
    fn signals_an_exiting_thread_drops_what_it_alone_held() {
        let mut s = Signals::new();
        let ignore = Action {
            handler: SIG_IGN,
            ..Action::default()
        };
        s.set_action(SIGRTMIN, ignore).unwrap();
        s.thread_mut(1);
        s.thread_mut(4).mask = bit(SIGCHLD) | bit(SIGRTMIN);
        s.post(SIGCHLD, 0, from(1)).unwrap();
        s.post(SIGRTMIN, 0, from(1)).unwrap();
        s.post(SIGRTMIN, 4, from(1)).unwrap();
        assert_eq!(
            s.remove_thread(4),
            Signals::THREAD_BYTES + 2 * Signals::QUEUED_BYTES,
            "its entry, its own and the cell's real-time signal"
        );
        assert_eq!(s.pending_for(1), 0, "SIGCHLD gone too");
        assert!(s.queued.is_empty());
        // Held by another thread as well: it stays.
        s.thread_mut(4).mask = bit(SIGCHLD);
        s.thread_mut(5).mask = bit(SIGCHLD);
        s.post(SIGCHLD, 0, from(1)).unwrap();
        s.remove_thread(4);
        assert_eq!(s.pending_for(5), bit(SIGCHLD));
    }

    fn notice(target: u32, sig: u8, pid: u32) -> Notice {
        Notice {
            target,
            tid: 0,
            sig,
            domain: 1,
            info: from(pid),
        }
    }

    #[test]
    fn signals_notices_coalesce_and_stay_bounded() {
        let mut n = Notices::new();
        for pid in 1..=3 {
            n.push(notice(7, SIGUSR1, pid)).unwrap();
        }
        n.push(notice(8, SIGUSR1, 1)).unwrap();
        for _ in 0..RT_QUEUED_MAX {
            n.push(notice(7, SIGRTMIN, 1)).unwrap();
        }
        assert_eq!(n.push(notice(7, SIGRTMIN + 1, 1)), Err(Full::Queue));
        n.push(notice(8, SIGRTMIN, 1)).unwrap();
        let all = n.take();
        assert_eq!(all.len(), 2 + RT_QUEUED_MAX + 1);
        assert_eq!(all[0], notice(7, SIGUSR1, 3), "the newest information");
        assert!(n.take().is_empty());
        // Threads named by the sender: bounded per target as real-time
        // ones are, one thread's standard signal coalescing.
        let to = |tid| Notice {
            tid,
            ..notice(7, SIGTERM, 1)
        };
        for tid in 1..=DIRECTED_MAX as u32 {
            n.push(to(tid)).unwrap();
        }
        n.push(to(1)).unwrap();
        assert_eq!(n.push(to(10_000)), Err(Full::Queue));
        n.push(notice(7, SIGTERM, 1)).unwrap();
        assert_eq!(n.take().len(), DIRECTED_MAX + 1);
    }

    #[test]
    fn signals_notices_taken_one_target_at_a_time() {
        let mut n = Notices::new();
        assert!(n.is_empty() && !n.holds(7));
        n.push(notice(7, SIGUSR1, 1)).unwrap();
        n.push(notice(8, SIGUSR1, 1)).unwrap();
        n.push(notice(7, SIGRTMIN, 1)).unwrap();
        n.push(notice(8, SIGTERM, 1)).unwrap();
        assert!(n.holds(7) && n.holds(8) && !n.holds(9));
        assert_eq!(n.take_first(7), Some(notice(7, SIGUSR1, 1)), "oldest first");
        assert_eq!(n.take_first(7), Some(notice(7, SIGRTMIN, 1)));
        assert_eq!(n.take_first(7), None);
        assert!(!n.holds(7) && !n.is_empty());
        n.forget(8);
        assert!(n.is_empty());
    }

    #[test]
    fn signals_notices_follow_a_retarget() {
        let mut n = Notices::new();
        let to = |target, tid| Notice {
            tid,
            ..notice(target, SIGTERM, 1)
        };
        n.push(notice(7, SIGUSR1, 1)).unwrap();
        n.push(notice(9, SIGUSR1, 2)).unwrap();
        n.push(notice(8, SIGUSR2, 1)).unwrap();
        for tid in 1..=DIRECTED_MAX as u32 {
            n.push(to(7, tid)).unwrap();
            n.push(to(9, tid + 1000)).unwrap();
        }
        n.retarget(7, 9);
        let all = n.take();
        assert_eq!(
            all.iter().filter(|m| m.target == 7).count(),
            0,
            "none left for the old identifier"
        );
        assert!(all.contains(&notice(8, SIGUSR2, 1)), "the others stay");
        let moved: Vec<_> = all.iter().filter(|m| m.target == 9).collect();
        assert_eq!(
            moved.iter().filter(|m| m.tid != 0).count(),
            DIRECTED_MAX,
            "still within the bound where two targets' notices meet"
        );
        assert_eq!(
            moved.iter().filter(|m| m.tid == 0).count(),
            1,
            "the same standard signal coalesced"
        );
    }

    #[test]
    fn signals_a_full_domain_leaves_the_others_room() {
        let mut n = Notices::new();
        for t in 0..DOMAIN_NOTICES_MAX as u32 {
            n.push(notice(t, SIGTERM, 1)).unwrap();
        }
        assert_eq!(n.push(notice(u32::MAX, SIGTERM, 1)), Err(Full::Queue));
        let other = Notice {
            domain: 2,
            ..notice(u32::MAX, SIGTERM, 1)
        };
        assert_eq!(n.push(other), Ok(()), "another domain's kill");
        n.push(notice(0, SIGTERM, 2)).unwrap();
    }

    #[test]
    fn signals_held_for_a_suspended_cell_stay_bounded() {
        let mut h = Held::new();
        for tid in 1..10_000 {
            h.hold(Notice {
                tid,
                ..notice(7, SIGTERM, 1)
            });
        }
        assert!(!h.hold(notice(7, SIGRTMIN, 1)), "real-time: dropped");
        assert!(h.hold(notice(7, SIGTERM, 1)), "to the cell: kept");
        assert!(h.hold(notice(7, SIGTERM, 2)), "coalesced");
        h.hold(notice(8, SIGUSR1, 1));
        let held = h.take(7);
        assert_eq!(held.len(), DIRECTED_MAX + 1);
        assert_eq!(held.last(), Some(&notice(7, SIGTERM, 2)));
        assert!(h.take(7).is_empty());
        assert_eq!(h.take(8), [notice(8, SIGUSR1, 1)]);
        assert!(h.is_empty());
        // What design D8 states: at most 31 + 64 notices of 32 bytes.
        assert_eq!(core::mem::size_of::<Notice>(), 32);
    }
}
