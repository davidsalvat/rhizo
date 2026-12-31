//! The threads of a cell, as plain data (spec `threads`, design D1–D3 of
//! `add-threads`): their registers, identifiers and what each waits for.
//!
//! The thread that runs (or ran last) is kept inline and the others in a
//! list, so a single-threaded cell allocates nothing. Time is passed in,
//! never read.

use crate::Registers;
use alloc::vec::Vec;
use core::mem::MaybeUninit;

/// `-ETIMEDOUT`, the result of a futex wait that timed out.
const ETIMEDOUT: u64 = -110i64 as u64;

/// What a thread waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// A sleep, until this monotonic time (nanoseconds); `u64::MAX`: until
    /// a signal ends it (`rt_sigsuspend`, `pause`, `rt_sigtimedwait`
    /// without a timeout; change `add-signals`, design D6).
    Sleep(u64),
    /// A futex wake on the word at `addr` with a bitset intersecting
    /// `bitset`, or the monotonic time `until`.
    Futex {
        addr: u64,
        bitset: u32,
        until: Option<u64>,
    },
    /// Descriptors: until a socket changes ([`Threads::wake_io`]) or the
    /// monotonic time `until`. The thread is back at its system-call
    /// instruction and makes the call again when it runs (design D3 of
    /// `add-sockets-and-poll`).
    Io { until: Option<u64> },
    /// The disk of a volume: a block to read, or room for one to write. The
    /// thread is back at its system-call instruction and makes the call
    /// again, from [`Thread::done`] on (design D6 of `add-volumes`).
    Volume,
    /// Commit `number` of the volume mounted as `mount` in the cell's
    /// files. The call is over and returns `result` then; with
    /// [`Thread::done`] other than 0 it is made again from there instead,
    /// as for [`Wait::Volume`]. No signal ends it.
    Commit {
        result: i64,
        mount: u32,
        number: u64,
    },
    /// The host's answer to the process it asked for (design D3 of
    /// `add-cell-processes`). The thread is back at its system-call
    /// instruction, for a copy of the cell to ask again. No signal ends it.
    Reply,
    /// A rest the kernel gives it between two instructions, until this
    /// monotonic time ([`Threads::rest`]). No signal ends it, as the thread
    /// is in no call, and no snapshot holds it.
    Rest(u64),
    // The states of a thread that can run come last: `is_ready` is then one
    // comparison.
    /// Nothing: it can run.
    Ready,
    /// Nothing: woken, it can run, and is back at its system-call
    /// instruction to make its call again (design D6 of
    /// `bound-long-calls`). A signal it takes first ends that call. Left
    /// when the thread enters the kernel, if the cell has other threads or
    /// signal state: only they ask.
    Again,
    /// As [`Again`](Self::Again), the disk having answered: no signal ends
    /// such a call.
    Answered,
    /// Nothing: it can run, and goes on with a call that gave up the CPU
    /// between two pieces, from [`Thread::done`] on, once it enters the
    /// kernel. Handlers wait for the end of that call (design D2 of
    /// `bound-long-calls`).
    Cut,
    /// Nothing: it can run, and the call it makes again is over, as another
    /// thread closed or replaced its descriptor.
    Closed,
}

impl Wait {
    /// Whether the thread can run.
    #[inline(always)]
    pub fn is_ready(self) -> bool {
        matches!(
            self,
            Wait::Ready | Wait::Again | Wait::Answered | Wait::Cut | Wait::Closed
        )
    }

    fn deadline(self) -> Option<u64> {
        match self {
            Wait::Ready
            | Wait::Again
            | Wait::Answered
            | Wait::Cut
            | Wait::Closed
            | Wait::Volume
            | Wait::Reply
            | Wait::Commit { .. } => None,
            Wait::Sleep(until) => (until != u64::MAX).then_some(until),
            Wait::Rest(until) => Some(until),
            Wait::Futex { until, .. } | Wait::Io { until } => until,
        }
    }
}

/// One thread of a cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    /// Identifier, unique among the threads the cell ever had.
    pub tid: u32,
    /// Saved user registers (FP/SIMD state and thread pointer included).
    pub regs: Registers,
    /// Address of the 32-bit word cleared and woken when the thread exits
    /// (`set_tid_address`, `CLONE_CHILD_CLEARTID`); 0 for none.
    pub clear_tid: u64,
    /// What it waits for.
    pub wait: Wait,
    /// Bytes the call the thread makes again has already moved, or with
    /// [`CUT`](Self::CUT) the parts of a long one, 0 at any other time
    /// (design D1 of `complete-blocking-calls`). Half a word, as
    /// no call moves more: it takes the room beside `tid`, and a switch of
    /// threads copies no more than without it.
    pub done: u32,
}

impl Thread {
    /// Set in [`done`](Self::done) when it holds the progress of a call that
    /// gave up the CPU and has no count to end with (design D2 of
    /// `bound-long-calls`): handlers wait for its end, and no snapshot holds
    /// it, as the call may be made from its start. No count is as high.
    pub const CUT: u32 = 1 << 31;

    /// A runnable thread with no clear-tid address.
    pub fn new(tid: u32, regs: Registers) -> Self {
        Self {
            tid,
            regs,
            clear_tid: 0,
            wait: Wait::Ready,
            done: 0,
        }
    }

    /// Makes the thread runnable if its deadline is at or before `now`; a
    /// futex wait that times out returns `-ETIMEDOUT`.
    fn expire(&mut self, now: u64) {
        if self.wait.deadline().is_some_and(|t| t <= now) {
            if let Wait::Futex { .. } = self.wait {
                self.regs.gpr[0] = ETIMEDOUT;
            }
            self.wait = match self.wait {
                Wait::Io { .. } => Wait::Again,
                _ => Wait::Ready,
            };
        }
    }
}

/// Swaps two records. On x86_64 by three plain copies, each one string
/// instruction there; elsewhere in place, as those are calls that move half
/// as much again, and `mem::swap` swaps a value this size byte by byte on a
/// strict-alignment target.
fn trade_places(a: &mut Thread, b: &mut Thread) {
    if !cfg!(target_arch = "x86_64") {
        return trade_words(a, b);
    }
    let a: *mut Thread = a;
    // SAFETY: `a` and `b` are two distinct, valid, aligned records; each is
    // read once and written once, and nothing between can panic, so neither
    // is dropped or duplicated.
    unsafe {
        let next = core::ptr::read(b);
        core::ptr::copy_nonoverlapping(a, b, 1);
        a.write(next);
    }
}

/// Swaps two records 32 bytes at a time.
fn trade_words(a: &mut Thread, b: &mut Thread) {
    type Words = [MaybeUninit<u64>; 4];
    const { assert!(size_of::<Thread>().is_multiple_of(size_of::<Words>())) };
    const { assert!(align_of::<Thread>() >= align_of::<Words>()) };
    let a = core::ptr::from_mut(a).cast::<Words>();
    let b = core::ptr::from_mut(b).cast::<Words>();
    for i in 0..size_of::<Thread>() / size_of::<Words>() {
        // SAFETY: `a` and `b` are two distinct, valid records, made whole of
        // such pieces and at least as aligned (asserted above); any bytes
        // make a piece, padding included. Nothing here panics or looks at a
        // record before all its pieces are in their place.
        unsafe {
            let ([a0, a1, a2, a3], [b0, b1, b2, b3]) = (a.add(i).read(), b.add(i).read());
            a.add(i).write([b0, b1, b2, b3]);
            b.add(i).write([a0, a1, a2, a3]);
        }
    }
}

/// The threads of a cell: never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Threads {
    current: Thread,
    /// The other threads, in the order they run after the current one.
    others: Vec<Thread>,
    next_tid: u32,
    /// When the cell's timer (`ITIMER_REAL`, change `add-signals`) is due,
    /// in monotonic nanoseconds; `u64::MAX` when it is not armed. Kept here
    /// so the scheduler sees it through [`wake_at`](Self::wake_at) and
    /// [`next`](Self::next) (design D2).
    pub alarm: u64,
    /// Whether a system call looks at its thread's [`Wait`] first: the cell
    /// has several threads, or the only one left is [`Wait::Closed`] or
    /// [`Wait::Cut`].
    look: bool,
    /// The thread whose memory call gave up the CPU between two pieces, 0
    /// for none: it runs first, and no other thread's call or fault takes
    /// effect until it ends (design D4 of `bound-long-calls`).
    pub open: u32,
}

impl Threads {
    /// A cell's first thread.
    pub fn new(first: Thread) -> Self {
        let next_tid = first.tid.saturating_add(1);
        Self {
            current: first,
            others: Vec::new(),
            next_tid,
            alarm: u64::MAX,
            look: false,
            open: 0,
        }
    }

    /// Gives the only thread of a table (a cell that has not run) the
    /// identifier `tid`; the next thread gets the one after it.
    pub fn renumber(&mut self, tid: u32) {
        debug_assert!(self.others.is_empty(), "a cell that has not run");
        self.current.tid = tid;
        self.next_tid = tid.saturating_add(1);
    }

    /// The only thread is now `first`, of a new program; identifiers go on
    /// from where they were.
    pub fn start_over(&mut self, first: Thread) {
        assert!(self.others.is_empty(), "threads of the old program");
        self.current = first;
        self.look = false;
    }

    /// Leaves only thread `tid`, in a copy of the cell that is a process it
    /// made; `false`, changing nothing, if there is none.
    pub fn only(&mut self, tid: u32) -> bool {
        if !self.make_current(tid) {
            return false;
        }
        self.others = Vec::new();
        self.look = false;
        self.open = 0;
        self.alarm = u64::MAX;
        true
    }

    /// Rebuilds a table from its parts, the current thread first (a
    /// snapshot); `None` if `threads` is empty. One among several that can
    /// run with a count was cut in a call for whose end the others wait.
    pub fn from_parts(threads: Vec<Thread>, next_tid: u32) -> Option<Self> {
        let look = threads.len() > 1;
        // Before the table is made, which a caller builds in its place.
        let mut open = 0;
        if look {
            let cut = |t: &&Thread| t.done != 0 && t.wait == Wait::Ready;
            open = threads.iter().find(cut).map_or(0, |t| t.tid);
        }
        let mut threads = threads.into_iter();
        let current = threads.next()?;
        Some(Self {
            current,
            others: threads.collect(),
            next_tid,
            alarm: u64::MAX,
            look,
            open,
        })
    }

    /// Every thread in the middle of a `getrandom` makes it from its start
    /// (design D2 of `bound-long-calls`).
    pub fn forget_cuts(&mut self) {
        for t in self.iter_mut() {
            if t.done & Thread::CUT != 0 {
                t.done = 0;
            }
        }
    }

    /// The thread that runs, or ran last.
    pub fn current(&self) -> &Thread {
        &self.current
    }

    /// The thread that runs, or ran last, mutably.
    pub fn current_mut(&mut self) -> &mut Thread {
        &mut self.current
    }

    /// Every thread, the current one first, then in the order they run.
    pub fn iter(&self) -> impl Iterator<Item = &Thread> {
        core::iter::once(&self.current).chain(&self.others)
    }

    /// Every thread, in the order of [`iter`](Self::iter), mutably.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Thread> {
        core::iter::once(&mut self.current).chain(&mut self.others)
    }

    /// The thread `tid`.
    pub fn get(&self, tid: u32) -> Option<&Thread> {
        self.iter().find(|t| t.tid == tid)
    }

    /// The thread `tid`, mutably.
    pub fn get_mut(&mut self, tid: u32) -> Option<&mut Thread> {
        core::iter::once(&mut self.current)
            .chain(&mut self.others)
            .find(|t| t.tid == tid)
    }

    /// Number of threads.
    pub fn len(&self) -> usize {
        1 + self.others.len()
    }

    /// Whether a system call looks at its thread's [`Wait`] first.
    #[inline(always)]
    pub fn look(&self) -> bool {
        self.look
    }

    /// The current thread enters its code: a call it makes again is made
    /// when it next enters the kernel, which has to see that.
    pub fn look_again(&mut self) {
        self.look |= matches!(self.current.wait, Wait::Again);
    }

    /// The current thread's call gives up the CPU between two pieces. With
    /// `own`, at its descriptor's own offset, the other threads wait for its
    /// end (design D4 of `bound-long-calls`).
    pub fn cut(&mut self, own: bool) {
        self.current.wait = Wait::Cut;
        self.look = true;
        if own && !self.others.is_empty() {
            self.open = self.current.tid;
        }
    }

    /// The current thread entered the kernel to make its call.
    pub fn looked(&mut self) {
        self.look = !self.others.is_empty();
        self.current.wait = Wait::Ready;
    }

    /// Always false: a cell has at least one thread.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// The identifier the next thread will get.
    pub fn next_tid(&self) -> u32 {
        self.next_tid
    }

    /// The threads a new, larger table would hold if the next
    /// [`spawn`](Self::spawn) needs one, 0 if there is room.
    pub fn grows_to(&self) -> usize {
        match self.others.len() == self.others.capacity() {
            true => (2 * self.others.len()).max(4),
            false => 0,
        }
    }

    /// Adds a runnable thread with `regs`, after every other; returns its
    /// identifier, or `None` when identifiers are exhausted or memory does
    /// not hold a larger table.
    #[inline(always)] // in every system call's code, as its one use
    pub fn spawn(&mut self, regs: Registers, clear_tid: u64) -> Option<u32> {
        let tid = self.next_tid;
        if tid > i32::MAX as u32 {
            return None; // identifiers are positive `pid_t` values
        }
        let more = self.grows_to().saturating_sub(self.others.len());
        self.others.try_reserve_exact(more).ok()?;
        self.next_tid += 1;
        self.others.push(Thread {
            clear_tid,
            ..Thread::new(tid, regs)
        });
        self.look = true;
        Some(tid)
    }

    /// Removes the current thread and returns it, unless it is the last
    /// one. The thread after it becomes current (it may not be runnable).
    pub fn exit_current(&mut self) -> Option<Thread> {
        if self.others.is_empty() {
            return None;
        }
        let next = self.others.remove(0);
        self.look = !self.others.is_empty() || matches!(next.wait, Wait::Closed | Wait::Cut);
        Some(core::mem::replace(&mut self.current, next))
    }

    /// Makes the current thread wait for `wait`.
    pub fn block(&mut self, wait: Wait) {
        self.current.wait = wait;
    }

    /// Thread `tid` rests until `until`, monotonic nanoseconds.
    pub fn rest(&mut self, tid: u32, until: u64) {
        if let Some(t) = self.get_mut(tid) {
            t.wait = Wait::Rest(until);
        }
    }

    /// Wakes up to `n` threads waiting on the futex word at `addr` with a
    /// bitset intersecting `bitset`, in the order they run after the
    /// current one; their wait returns 0. Returns how many it woke.
    pub fn wake(&mut self, addr: u64, bitset: u32, n: u32) -> u32 {
        self.requeue(addr, bitset, n, 0, addr)
    }

    /// [`wake`](Self::wake), then moves up to `moves` of the other threads
    /// it could have woken to the word at `to`, where they go on waiting
    /// with their bitset and deadline. Returns how many it woke and moved.
    pub fn requeue(&mut self, addr: u64, bitset: u32, wakes: u32, moves: u32, to: u64) -> u32 {
        let (mut woken, mut moved) = (0, 0);
        for t in self
            .others
            .iter_mut()
            .chain(core::iter::once(&mut self.current))
        {
            if woken == wakes && moved == moves {
                break;
            }
            if let Wait::Futex {
                addr: a, bitset: b, ..
            } = &mut t.wait
                && *a == addr
                && *b & bitset != 0
            {
                if woken == wakes {
                    *a = to;
                    moved += 1;
                    continue;
                }
                t.wait = Wait::Ready;
                t.regs.gpr[0] = 0;
                woken += 1;
            }
        }
        woken + moved
    }

    /// Makes thread `tid` the current one (the caller of a system call, when
    /// threads of the cell run on several CPUs: design D4 of
    /// `add-parallel-threads`); the previous current thread takes its place
    /// in the order. Returns whether `tid` exists.
    pub fn make_current(&mut self, tid: u32) -> bool {
        if self.current.tid == tid {
            return true;
        }
        match self.others.iter_mut().find(|t| t.tid == tid) {
            Some(t) => {
                core::mem::swap(&mut self.current, t);
                true
            }
            None => false,
        }
    }

    /// Wakes the threads whose deadline is at or before `now` among those
    /// `busy` does not name (threads running on other CPUs), then returns
    /// the runnable one with the lowest identifier above `after`, or else
    /// the lowest of all: turns by identifier among several CPUs (design D5
    /// of `add-parallel-threads`). Leaves the current thread as it is.
    pub fn pick(&mut self, now: u64, after: u32, busy: impl Fn(u32) -> bool) -> Option<u32> {
        if self.open != 0 && !busy(self.open) {
            return Some(self.open);
        }
        let (mut next, mut first) = (None::<u32>, None::<u32>);
        for t in core::iter::once(&mut self.current).chain(&mut self.others) {
            if busy(t.tid) {
                continue;
            }
            t.expire(now);
            if !t.wait.is_ready() {
                continue;
            }
            if t.tid > after && next.is_none_or(|n| t.tid < n) {
                next = Some(t.tid);
            }
            if first.is_none_or(|f| t.tid < f) {
                first = Some(t.tid);
            }
        }
        next.or(first)
    }

    /// Wakes the threads whose deadline is at or before `now`, then makes
    /// current the next runnable thread after the current one (the current
    /// one last). Returns whether a thread can run, or the cell's timer is
    /// due (its signal may wake one: design D2 of `add-signals`).
    pub fn next(&mut self, now: u64) -> bool {
        if self.others.is_empty() && self.current.wait.is_ready() {
            return true;
        }
        if self.open != 0 {
            return self.make_current(self.open);
        }
        self.current.expire(now);
        let mut found = None;
        for (i, t) in self.others.iter_mut().enumerate() {
            t.expire(now);
            if found.is_none() && t.wait.is_ready() {
                found = Some(i);
            }
        }
        match found {
            Some(i) => {
                // The current thread goes last; the ones skipped keep their
                // order before it. The two records trade places, and only
                // the ones after `i` move: with two threads, nothing does
                // (design D2 of `fast-thread-switch-aarch64`).
                trade_places(&mut self.current, &mut self.others[i]);
                self.others[i..].rotate_left(1);
                true
            }
            None => self.current.wait.is_ready() || self.alarm <= now,
        }
    }

    /// Makes every thread waiting on descriptors runnable: something they
    /// may wait for happened, and each makes its call again. Returns whether
    /// one did.
    pub fn wake_io(&mut self) -> bool {
        let mut woken = false;
        for t in core::iter::once(&mut self.current).chain(&mut self.others) {
            if let Wait::Io { .. } = t.wait {
                t.wait = Wait::Again;
                woken = true;
            }
        }
        woken
    }

    /// Whether thread `tid` waits for the end of another's memory call.
    pub fn waits_for_open(&self, tid: u32) -> bool {
        self.open != 0 && self.open != tid
    }

    /// Whether a thread waits on descriptors.
    pub fn waits_on_io(&self) -> bool {
        self.iter().any(|t| matches!(t.wait, Wait::Io { .. }))
    }

    /// Whether a thread can run without waiting.
    pub fn is_runnable(&self) -> bool {
        self.iter().any(|t| t.wait.is_ready())
    }

    /// The earliest deadline among waiting threads and the cell's timer.
    pub fn wake_at(&self) -> Option<u64> {
        let alarm = (self.alarm != u64::MAX).then_some(self.alarm);
        self.iter()
            .filter_map(|t| t.wait.deadline())
            .chain(alarm)
            .min()
    }

    /// Ends every sleep, times out every timed futex wait and makes an
    /// armed timer due (a template is instantiated at an arbitrary time: its
    /// deadlines mean nothing).
    pub fn expire_timers(&mut self) {
        for t in core::iter::once(&mut self.current).chain(&mut self.others) {
            t.expire(u64::MAX);
        }
        if self.alarm != u64::MAX {
            self.alarm = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn regs(mark: u64) -> Registers {
        let mut r = Registers::default();
        r.gpr[0] = mark;
        r
    }

    fn futex(addr: u64, bitset: u32, until: Option<u64>) -> Wait {
        Wait::Futex {
            addr,
            bitset,
            until,
        }
    }

    /// Both ways to swap two records, whichever this architecture uses,
    /// move every field, the last register included.
    #[test]
    fn records_trade_places_whole() {
        let filled = |m: u64| Thread {
            tid: m as u32,
            regs: Registers {
                gpr: core::array::from_fn(|i| m << 32 | i as u64),
                fp: crate::FpState(core::array::from_fn(|i| m << 40 | i as u64)),
                ..regs(m)
            },
            clear_tid: m + 1,
            wait: futex(m + 2, 3, Some(m + 4)),
            done: m as u32 + 5,
        };
        for swap in [trade_places, trade_words] {
            let (mut a, mut b) = (filled(100), filled(200));
            swap(&mut a, &mut b);
            assert_eq!((a, b), (filled(200), filled(100)));
        }
    }

    /// Three threads: 7 (current), 8, 9.
    fn three() -> Threads {
        let mut t = Threads::new(Thread::new(7, regs(0)));
        assert_eq!(t.spawn(regs(1), 0), Some(8));
        assert_eq!(t.spawn(regs(2), 0x1000), Some(9));
        t
    }

    fn order(t: &Threads) -> Vec<u32> {
        t.iter().map(|t| t.tid).collect()
    }

    #[test]
    fn threads_take_turns_in_creation_order() {
        let mut t = three();
        let mut ran = Vec::new();
        for _ in 0..6 {
            assert!(t.next(0));
            ran.push(t.current().tid);
        }
        assert_eq!(ran, [8, 9, 7, 8, 9, 7]);
        assert_eq!(t.len(), 3);
    }

    #[test]
    fn a_single_thread_keeps_running_and_allocates_nothing() {
        let mut t = Threads::new(Thread::new(5, regs(0)));
        assert!(t.next(0));
        assert_eq!(t.current().tid, 5);
        assert_eq!(t.others.capacity(), 0);
        t.block(Wait::Sleep(100));
        assert!(!t.next(99), "asleep until 100");
        assert_eq!(t.wake_at(), Some(100));
        assert!(t.next(100));
        assert_eq!(t.wake_at(), None);
    }

    #[test]
    fn signals_endless_sleep_has_no_deadline() {
        let mut t = Threads::new(Thread::new(5, regs(0)));
        t.block(Wait::Sleep(u64::MAX));
        assert_eq!(t.wake_at(), None, "only a signal ends it");
        assert!(!t.next(u64::MAX - 1));
        t.expire_timers();
        assert_eq!(
            t.current().wait,
            Wait::Sleep(u64::MAX),
            "a template's copy keeps it"
        );
    }

    #[test]
    fn signals_timer_due_while_every_thread_waits() {
        let mut t = three();
        for _ in 0..3 {
            t.block(Wait::Futex {
                addr: 8,
                bitset: 1,
                until: None,
            });
            t.next(0);
        }
        assert!(!t.next(0), "everyone waits");
        assert_eq!(t.wake_at(), None);
        t.alarm = 500;
        assert_eq!(t.wake_at(), Some(500), "the scheduler wakes the cell");
        assert!(!t.next(499));
        assert!(t.next(500), "the timer is due: its signal may wake one");
        t.alarm = 9_000;
        t.expire_timers();
        assert_eq!(t.alarm, 0, "a template's copy: due at once");
        t.alarm = u64::MAX;
        t.expire_timers();
        assert_eq!(t.alarm, u64::MAX, "not armed stays not armed");
    }

    #[test]
    fn threads_waiting_on_descriptors_wake_on_a_change_or_their_deadline() {
        let mut t = three();
        t.block(Wait::Io { until: None }); // 7
        assert!(t.waits_on_io());
        assert!(t.next(0));
        t.block(Wait::Io { until: Some(50) }); // 8
        assert!(t.next(0));
        t.block(Wait::Sleep(1000)); // 9
        assert!(!t.next(10), "nobody can run");
        assert_eq!(t.wake_at(), Some(50));
        let pc = t.get_mut(8).unwrap().regs.gpr[0];
        assert!(t.next(50), "the deadline makes 8 run");
        assert_eq!(t.current().tid, 8);
        assert_eq!(
            t.current().regs.gpr[0],
            pc,
            "its call is made again, untouched"
        );
        t.block(Wait::Io { until: None });
        assert!(t.wake_io(), "a socket changed");
        assert!(!t.waits_on_io());
        assert!(t.next(60));
        assert!(!t.wake_io(), "nobody waits any more");
    }

    #[test]
    fn only_threads_waiting_on_descriptors_make_their_calls_again() {
        let commit = Wait::Commit {
            result: 0,
            mount: 1,
            number: 2,
        };
        for wait in [
            Wait::Sleep(1000),
            Wait::Sleep(u64::MAX),
            futex(0x2000, u32::MAX, None),
            futex(0x2000, u32::MAX, Some(1000)),
            Wait::Volume,
            commit,
        ] {
            let mut t = three();
            t.block(Wait::Io { until: None }); // 7
            assert!(t.next(0));
            t.block(wait); // 8
            assert!(t.next(0));
            assert!(t.wake_io());
            let waits: Vec<Wait> = [7, 8, 9]
                .iter()
                .map(|&tid| t.get_mut(tid).unwrap().wait)
                .collect();
            assert_eq!(waits, [Wait::Again, wait, Wait::Ready]);
        }
    }

    #[test]
    fn blocked_threads_are_skipped_and_woken_by_a_matching_wake() {
        let mut t = three();
        t.block(futex(0x2000, u32::MAX, None)); // 7 waits
        assert!(t.next(0));
        assert_eq!(t.current().tid, 8);
        t.block(futex(0x2000, 0b01, None)); // 8 waits, bitset 1
        assert!(t.next(0));
        assert_eq!(t.current().tid, 9);
        t.block(futex(0x3000, u32::MAX, None)); // 9 waits elsewhere
        assert!(!t.next(0), "everyone waits");
        assert!(!t.is_runnable());
        assert_eq!(t.wake_at(), None, "no deadline: parked");

        assert_eq!(t.wake(0x2000, 0b10, 5), 1, "only 7's bitset matches");
        assert!(t.next(0));
        assert_eq!(t.current().tid, 7);
        assert_eq!(t.current().regs.gpr[0], 0, "the wait returns 0");
        assert_eq!(t.wake(0x2000, u32::MAX, 5), 1, "8 is the last waiter");
        assert_eq!(t.wake(0x2000, u32::MAX, 5), 0);
        assert_eq!(t.wake(0x3000, u32::MAX, 0), 0, "a wake of 0 wakes none");
    }

    /// Design D3 of `trap-bus-locks`.
    #[test]
    fn a_thread_rests_and_goes_on_as_it_was() {
        let mut t = three();
        t.rest(7, 150);
        t.rest(9, 200);
        let regs = t.get(7).unwrap().regs;
        t.wake_io();
        assert!(t.next(149));
        assert_eq!(t.current().tid, 8, "the one that does not rest");
        t.block(futex(0x40, 1, None));
        assert_eq!(t.wake_at(), Some(150));
        assert!(t.next(150));
        assert_eq!((t.current().tid, t.current().regs), (7, regs));
    }

    #[test]
    fn wakes_go_in_turn_order_up_to_n() {
        let mut t = three();
        assert!(t.next(0)); // 8 current; order 8, 9, 7
        for _ in 0..3 {
            t.block(futex(0x40, 1, None));
            t.next(0);
        }
        assert!(!t.is_runnable());
        assert_eq!(order(&t), [7, 8, 9]);
        assert_eq!(t.wake(0x40, 1, 2), 2);
        let woken: Vec<u32> = t
            .iter()
            .filter(|t| t.wait == Wait::Ready)
            .map(|t| t.tid)
            .collect();
        assert_eq!(woken, [8, 9], "the threads after the current one first");
    }

    #[test]
    fn timeouts_return_etimedout_and_sleeps_return_as_set() {
        let mut t = three();
        t.current_mut().regs.gpr[0] = 0;
        t.block(Wait::Sleep(50)); // 7
        t.next(0);
        t.block(futex(0x10, 1, Some(30))); // 8
        t.next(0);
        t.block(futex(0x10, 1, Some(80))); // 9
        assert!(!t.next(10));
        assert_eq!(t.wake_at(), Some(30));
        assert!(t.next(30));
        assert_eq!(t.current().tid, 8);
        assert_eq!(t.current().regs.gpr[0], ETIMEDOUT);
        assert_eq!(t.wake_at(), Some(50));
        t.block(Wait::Sleep(1000));
        assert!(t.next(60));
        assert_eq!(t.current().tid, 7);
        assert_eq!(t.current().regs.gpr[0], 0, "a sleep's result stays");
    }

    #[test]
    fn exit_removes_the_current_thread_but_never_the_last() {
        let mut t = three();
        let gone = t.exit_current().expect("not the last");
        assert_eq!(gone.tid, 7);
        assert_eq!(order(&t), [8, 9]);
        assert_eq!(t.exit_current().map(|g| g.tid), Some(8));
        assert_eq!(t.exit_current(), None, "the last thread stays");
        assert_eq!(t.current().tid, 9);
        assert_eq!(t.current().clear_tid, 0x1000);
        assert_eq!(t.spawn(regs(3), 0), Some(10), "identifiers are not reused");
        assert_eq!(t.get_mut(10).map(|t| t.regs.gpr[0]), Some(3));
        assert!(t.get_mut(7).is_none());
    }

    #[test]
    fn templates_expire_every_deadline_but_untimed_waits() {
        let mut t = three();
        t.block(Wait::Sleep(u64::MAX - 1));
        t.next(0);
        t.block(futex(0x10, 1, Some(1 << 60)));
        t.next(0);
        t.block(futex(0x10, 1, None));
        t.expire_timers();
        let waits: Vec<Wait> = t.iter().map(|t| t.wait).collect();
        assert_eq!(waits, [futex(0x10, 1, None), Wait::Ready, Wait::Ready]);
        assert_eq!(t.get_mut(8).unwrap().regs.gpr[0], ETIMEDOUT);
    }

    #[test]
    fn identifiers_stay_positive() {
        let mut t = Threads::new(Thread::new(i32::MAX as u32, regs(0)));
        assert_eq!(t.spawn(regs(0), 0), None);
        let copy = Threads::from_parts(t.iter().cloned().collect(), t.next_tid()).unwrap();
        assert_eq!(copy, t, "a table rebuilt from its parts is the same");
        assert!(Threads::from_parts(Vec::new(), 1).is_none());
    }

    #[test]
    fn a_thread_made_current_keeps_its_state() {
        let mut t = three();
        t.get_mut(9).unwrap().regs.gpr[1] = 99;
        assert!(t.make_current(9));
        assert_eq!(t.current().tid, 9);
        assert_eq!(t.current().regs.gpr[1], 99);
        assert_eq!(t.current().clear_tid, 0x1000);
        assert_eq!(order(&t), [9, 8, 7], "7 takes 9's place");
        assert!(t.make_current(9), "already current");
        assert!(!t.make_current(4), "no such thread");
        assert_eq!(t.get(8).map(|t| t.regs.gpr[0]), Some(1));
        assert!(t.get(4).is_none());
    }

    #[test]
    fn picks_go_by_identifier_skipping_busy_and_waiting_threads() {
        let mut t = three(); // 7, 8, 9
        let none = |_| false;
        assert_eq!(t.pick(0, 0, none), Some(7));
        assert_eq!(t.pick(0, 7, none), Some(8));
        assert_eq!(t.pick(0, 9, none), Some(7), "wraps around");
        assert_eq!(t.pick(0, 7, |tid| tid == 8), Some(9), "8 runs elsewhere");
        t.get_mut(9).unwrap().wait = futex(0x10, 1, Some(50));
        assert_eq!(t.pick(0, 8, none), Some(7), "9 waits");
        assert_eq!(t.pick(50, 8, none), Some(9), "until its deadline");
        assert_eq!(t.get(9).unwrap().regs.gpr[0], ETIMEDOUT);
        assert_eq!(t.current().tid, 7, "the current thread stays");
        t.get_mut(7).unwrap().wait = Wait::Sleep(10);
        assert_eq!(t.pick(5, 0, |tid| tid != 7), None, "7 sleeps, others busy");
        t.get_mut(8).unwrap().wait = Wait::Sleep(3);
        assert_eq!(
            t.pick(5, 0, |tid| tid >= 8),
            None,
            "a busy thread is left alone"
        );
        assert_eq!(t.get(8).unwrap().wait, Wait::Sleep(3));
    }

    proptest! {
        /// Several CPUs taking turns: whatever threads are busy elsewhere or
        /// blocked, a pick returns a free runnable thread whenever one
        /// exists, and successive picks visit every free runnable thread
        /// before any twice.
        #[test]
        fn picks_visit_every_free_runnable_thread_in_turn(
            states in proptest::collection::vec(0u8..3, 1..8),
        ) {
            // 0: runnable, 1: blocked, 2: busy on another CPU.
            let mut t = Threads::new(Thread::new(1, regs(0)));
            for _ in 1..states.len() {
                t.spawn(regs(0), 0);
            }
            for (i, &s) in states.iter().enumerate() {
                if s == 1 {
                    t.get_mut(1 + i as u32).unwrap().wait = futex(0x10, 1, None);
                }
            }
            let busy = |tid: u32| states[tid as usize - 1] == 2;
            let free = states.iter().filter(|&&s| s == 0).count();
            let mut seen = std::collections::BTreeSet::new();
            let mut after = 0;
            for _ in 0..free {
                let tid = t.pick(0, after, busy);
                prop_assert!(tid.is_some());
                let tid = tid.unwrap();
                prop_assert_eq!(states[tid as usize - 1], 0);
                prop_assert!(seen.insert(tid), "{} picked twice in a turn", tid);
                after = tid;
            }
            prop_assert_eq!(t.pick(0, after, busy).is_some(), free > 0);
        }

        /// Whatever threads block and wake, every runnable thread runs
        /// within one turn of all the others, and no blocked thread runs.
        #[test]
        fn runnable_threads_all_run_and_blocked_ones_never(
            blocked in proptest::collection::vec(any::<bool>(), 1..8)
        ) {
            let mut t = Threads::new(Thread::new(1, regs(0)));
            for _ in 1..blocked.len() {
                t.spawn(regs(0), 0);
            }
            for (i, &b) in blocked.iter().enumerate() {
                if b {
                    t.get_mut(1 + i as u32).unwrap().wait = futex(0x10, 1, None);
                }
            }
            let ready = blocked.iter().filter(|&&b| !b).count();
            let mut seen = std::collections::BTreeSet::new();
            for _ in 0..ready {
                prop_assert!(t.next(0));
                prop_assert_eq!(t.current().wait, Wait::Ready);
                seen.insert(t.current().tid);
            }
            prop_assert_eq!(seen.len(), ready, "each runnable thread ran once");
            prop_assert_eq!(t.next(0), ready > 0);
        }
    }
}
