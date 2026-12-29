//! Delivering signals to a cell's threads (change `add-signals`, design D4
//! and D5): on the slow paths only, the start of a thread's turn on a CPU,
//! a call that made a signal deliverable (`Outcome::Signal`) and a timer
//! interrupt, never on the return of an ordinary call. What a delivery
//! does is `rhizo-abi`'s; this file gives it the cell's memory and keeps
//! the CPU's FP/SIMD registers in step. It also holds the AArch64 return
//! page.

use super::*;
use rhizo_abi::Delivered;
use rhizo_cell::signals::{Notice, Notices, SIGKILL, Signals};
use rhizo_hal::PhysicalMemory;
use rhizo_snapshot::SignalState;

/// Whether notices between cells wait for the host to post them (design
/// D8): set by the sender, who also raises the flag of requests on kernel
/// endpoints, cleared by [`Host::serve_notices`], which
/// [`Host::serve_requests`] calls while it is set (hook H1 of design D10).
pub(super) static NOTICES: AtomicBool = AtomicBool::new(false);

/// The notices waiting for the host (design D8, 3), taken under the
/// sockets' lock by senders, alone by the host.
static TABLE: Global<Notices> = Global::new(Notices::new());

/// Notices posted to parked cells whose tables did not fit and that wake
/// one of their threads (posting may write their memory), kept for when
/// they have their tables again (`park::Unparked::Kept`), oldest first,
/// within the senders' bounds ([`Notices::push`]). A cell's are posted
/// before it runs or the host takes it ([`post_kept`]), or dropped where
/// it ends ([`forget_kept`]): never in between, so no look can miss them.
static KEPT: Global<Notices> = Global::new(Notices::new());

/// Whether [`KEPT`] holds a notice: one load where a parked cell gets its
/// tables back or ends.
static KEPT_ANY: AtomicBool = AtomicBool::new(false);

/// Notices dropped because [`KEPT`] was full: past the senders' own
/// bounds per domain and per target, or with no room left in the heap.
static KEPT_DROPPED: AtomicU64 = AtomicU64::new(0);

/// Whether notices are kept for cell `id`.
pub(super) fn has_kept(id: u32) -> bool {
    KEPT_ANY.load(Ordering::Acquire) && KEPT.with(|k| k.holds(id))
}

/// Keeps `n` for its parked target; past a bound it is dropped and
/// counted in [`KEPT_DROPPED`].
fn keep_notice(n: Notice) {
    if KEPT.with(|k| k.push(n)).is_ok() {
        KEPT_ANY.store(true, Ordering::Release);
    } else {
        KEPT_DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

/// Posts the notices kept for `live`, which has its tables again, oldest
/// first, taking them out one at a time (no allocation, memory being
/// short): whether a thread of it can run now.
#[cold]
#[inline(never)]
pub(super) fn post_kept(live: &mut Live) -> bool {
    let mut runs = false;
    while let Some(notice) = KEPT.with(|k| {
        let n = k.take_first(live.cell.id);
        KEPT_ANY.store(!k.is_empty(), Ordering::Release);
        n
    }) {
        runs |= post(live, notice);
    }
    runs
}

/// How often a cell that waits on with notices kept for it tries to get its
/// tables back.
const RETRY_NS: u64 = 10_000_000;

/// Puts `live`, parked and out of the scheduler, back as it was. With
/// notices kept for it, it sleeps until it tries for its tables again: a
/// change on a socket it waits on nudges it, which it sees then.
#[cold]
#[inline(never)]
pub(super) fn file_parked(s: &mut Shared, mut live: Box<Live>) {
    nudge(s, &mut live);
    if live.cell.threads.is_runnable() || !has_kept(live.cell.id) {
        return file(s, None, live);
    }
    let retry = now_ns() + RETRY_NS;
    let wake = live.cell.threads.wake_at().unwrap_or(retry).min(retry);
    live.ready = Ready::event(wake);
    s.sched.sleep(live, wake);
}

/// How `live`, picked to run at `now` and refused memory for its tables,
/// goes back. Kept notices alone do not end it for that: it waits on, unless
/// one of them ends it by its default action, which needs no tables.
#[cold]
#[inline(never)]
pub(super) fn refused(live: &mut Live, now: u64) -> Back {
    let id = live.cell.id;
    if has_kept(id) {
        let ends = KEPT.with(|k| {
            let mut kept = k.of(id);
            kept.find(|n| live.abi.notice_ends(&live.cell, n))
                .map(|n| n.sig)
        });
        if let Some(sig) = ends {
            return Back::End(Ending::Signal(sig.into()));
        }
        if !live.cell.threads.next(now) {
            return Back::Parked;
        }
    }
    live.short = short(&live.frames);
    Back::End(Ending::Fault)
}

/// Drops the notices kept for cell `id`, which ends: called where every
/// cell ends (`sched::end`), its record still in hand, so that no notice
/// is kept for it after.
pub(super) fn forget_kept(id: u32) {
    if KEPT_ANY.load(Ordering::Acquire) {
        KEPT.with(|k| {
            k.forget(id);
            KEPT_ANY.store(!k.is_empty(), Ordering::Release);
        });
    }
}

/// A system call files `notice` for the host: whether it fit. The boot
/// CPU is told as of a request on a kernel endpoint ([`asked`]): it looks
/// before it waits, and is woken if another CPU made the call.
pub(super) fn notify(notice: Notice) -> bool {
    if TABLE.with(|t| t.push(notice)).is_err() {
        return false;
    }
    NOTICES.store(true, Ordering::Release);
    asked();
    true
}

/// The notices waiting for cell `old` name `new` from now on: called
/// where the tree gives a resumed cell its new identifier, or its old one
/// back, inside [`Host::tree_mut`]. That holds the sockets' lock whenever
/// other CPUs run cells, and a sender finds its target and files the
/// notice in one system call under that lock: every notice for `old` is in
/// the table by then, and every later one names `new`. Costs one load
/// while no notice waits.
pub(super) fn retarget(old: u32, new: u32) {
    if NOTICES.load(Ordering::Acquire) {
        TABLE.with(|t| t.retarget(old, new));
    }
}

/// Where a signal from the host went ([`Host::signal`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Posted {
    /// Into a live cell's records.
    Live,
    /// Held for a suspended cell's resume.
    Held,
    /// Past the bounds of a suspended cell's held signals (a real-time
    /// one, or one more for a thread), as a cell's notice would be.
    Dropped,
    /// To a cell that is neither live nor suspended.
    Gone,
}

impl Host {
    /// How many notices kept for parked cells were dropped past their
    /// bounds (tests).
    #[cfg(feature = "ktest")]
    pub fn kept_dropped() -> u64 {
        KEPT_DROPPED.load(Ordering::Relaxed)
    }

    /// Posts the notices filed, as the host's loop does, without running a
    /// cell (tests).
    #[cfg(feature = "ktest")]
    pub fn post_notices(&mut self) {
        self.serve_notices();
    }

    /// Files signal `sig` for cell `target` as another cell's system call
    /// would, without the host posting it yet (tests).
    #[cfg(feature = "ktest")]
    pub fn file_signal(target: u32, sig: u8) -> bool {
        let info = rhizo_cell::signals::Info {
            code: 0,
            pid: 0,
            addr: 0,
        };
        notify(Notice {
            target,
            tid: 0,
            sig,
            domain: target,
            info,
        })
    }

    /// Posts the notices between cells that wait (design D8, 4), from
    /// [`serve_requests`](Self::serve_requests): the host's loop pays
    /// nothing more for them.
    #[cold]
    #[inline(never)]
    pub(super) fn serve_notices(&mut self) {
        NOTICES.store(false, Ordering::Release);
        for notice in TABLE.with(Notices::take) {
            self.post_notice(notice);
        }
    }

    /// Posts `notice` into its target: a live one is taken out of the
    /// scheduler and filed again, runnable if a thread of it can run now;
    /// a suspended one keeps it for its resume, within the bounds of
    /// [`Held`](rhizo_cell::signals::Held); any other target is gone, and
    /// the notice with it.
    ///
    /// `SIGKILL` ends a live one at once. A parked one whose tables do not
    /// fit (change `park-idle-cells`) stays parked: a notice that wakes
    /// none of its threads is posted into its records, which needs no
    /// tables; one that wakes a thread is kept, to be posted with its tables
    /// ([`post_kept`]). Either way it waits on as it did, trying again for
    /// its tables while one is kept; one that ends it by its default action
    /// has it run next, to end ([`refused`]).
    fn post_notice(&mut self, notice: Notice) -> Posted {
        if self.is_suspended(notice.target) {
            return match self.held_signals.hold(notice) {
                true => Posted::Held,
                false => Posted::Dropped,
            };
        }
        if let Some((mut live, wake)) = self.take_to_end(notice.target) {
            // `SIGKILL` can be neither caught nor blocked: it ends the cell
            // here, needing no record nor memory the cell may not have.
            if notice.sig == SIGKILL {
                self.end(live, Ending::Signal(SIGKILL.into()));
                return Posted::Live;
            }
            let mut runs = false;
            match park::unpark(&mut live) {
                park::Unparked::Refused
                    if has_kept(live.cell.id) || live.abi.notice_wakes(&live.cell, &notice) =>
                {
                    let ends = live.abi.notice_ends(&live.cell, &notice);
                    keep_notice(notice);
                    // Not if it was dropped, past a bound.
                    match ends && has_kept(live.cell.id) {
                        true => self.requeue(live, None),
                        false => self.admit(|s| file_parked(s, live)),
                    }
                    return Posted::Live;
                }
                park::Unparked::Refused | park::Unparked::Back => {}
                park::Unparked::Kept => runs = post_kept(&mut live),
            }
            runs |= post(&mut live, notice);
            // What a CPU cap holds ends now, not at its next turn (design D4
            // of `owe-cap-overrun`).
            if self.by_weight
                && let Some(sig) = ends_by(&live)
                && self.locked(|s| s.sched.held(live.cell.id))
            {
                self.end(live, Ending::Signal(sig.into()));
                return Posted::Live;
            }
            match live.parked.is_some() {
                true => self.admit(|s| file_parked(s, live)),
                false => self.requeue(live, if runs { None } else { wake }),
            }
            return Posted::Live;
        }
        Posted::Gone
    }

    /// Sends signal `sig` from the host to cell `target` (design D9): as
    /// a notice between cells, within the same bounds, with `si_code`
    /// `SI_KERNEL` and `si_pid` 0.
    #[cfg_attr(
        not(any(feature = "control", feature = "ktest")),
        allow(dead_code, reason = "used by the control kernel and in-kernel tests")
    )]
    pub fn signal(&mut self, target: u32, sig: u8) -> Posted {
        // `SI_KERNEL`, as for the kernel's own signals.
        let info = rhizo_cell::signals::Info {
            code: 0x80,
            pid: 0,
            addr: 0,
        };
        // The host's domain, 0: it shares no room with a cell's.
        let domain = 0;
        self.post_notice(Notice {
            target,
            tid: 0,
            sig,
            domain,
            info,
        })
    }

    /// Posts the signals held for suspended cell `origin` into `live`,
    /// just resumed from it and not yet scheduled.
    #[cold]
    #[inline(never)]
    pub(super) fn post_held(&mut self, origin: u32, live: &mut Live) {
        for notice in self.held_signals.take(origin) {
            post(live, seen_in(live.cell.domain, notice));
        }
    }

    /// Moves the signals held for suspended cell `id` into its `snapshot`,
    /// so that a save holds them (design D11): its resume finds them there.
    /// `false` without memory for it: the snapshot is as it was, and they
    /// are still held.
    #[cfg_attr(
        not(any(feature = "control", feature = "ktest")),
        allow(dead_code, reason = "used by the control kernel and in-kernel tests")
    )]
    #[must_use]
    pub fn record_signals(&mut self, snapshot: &mut Snapshot, id: u32) -> bool {
        let held = self.held_signals.of(id);
        if held.is_empty() {
            return true;
        }
        let Some(_aside) = hold(snapshot.post_room(held.len())) else {
            return false;
        };
        let domain = snapshot.domain();
        let held: Vec<Notice> = held.iter().map(|&n| seen_in(domain, n)).collect();
        let Some(more) = snapshot.post_signals(&held) else {
            return false;
        };
        self.held_signals.take(id);
        // Its resume takes over what is counted for it.
        if let Some(at) = self.suspended.iter().position(|s| s.id == id) {
            self.recount(at, self.suspended[at].heap + more);
        }
        true
    }

    /// Suspended cell `id` is gone: so are the signals held for it.
    pub(super) fn forget_signals(&mut self, id: u32) {
        if !self.held_signals.is_empty() {
            self.held_signals.take(id);
        }
    }
}

/// Gives the senders in `signals`, of a cell now in another domain, their
/// numbers there: `numbers` has what each that came along had and has now.
/// Any other, whose number may be another cell's there, is not shown (0).
#[cold]
#[inline(never)]
pub(super) fn moved(signals: &mut Signals, numbers: &[(u32, u32)]) {
    signals.rename_senders(|pid| {
        let known = numbers.iter().find(|n| pid != 0 && n.0 == pid);
        known.map_or(0, |n| n.1)
    });
}

/// `notice` as a cell of `domain` gets it: a sender's number means nothing
/// in another domain, and is not shown there (the cell was moved while the
/// signal was held).
fn seen_in(domain: u32, mut notice: Notice) -> Notice {
    if notice.domain != domain {
        notice.info.pid = 0;
    }
    notice
}

/// `live`, just made of another cell and in no scheduler, keeps what a copy
/// keeps of its signal state, counted against its memory.
#[cold]
#[inline(never)]
pub(super) fn copied(live: &mut Live) {
    if let Some(s) = live.cell.signals.as_deref_mut() {
        s.keep_for_copy();
        live.frames.bring(s.bytes());
    }
}

/// Gives `live`, just restored and in no scheduler, its signal state and
/// its timer's deadline ([`recorded`]), and has its pending signals
/// interrupt its threads: one held while the cell was suspended reached
/// none yet. Its state counts whatever the limit (change
/// `count-restored-cells`), unless the cell is `back` from its suspension
/// with what it was counted for.
#[cold]
#[inline(never)]
pub(super) fn restored(live: &mut Live, state: SignalState, back: bool) {
    let SignalState { signals, alarm } = state;
    if !back {
        live.frames.bring(signals.bytes());
    }
    live.cell.signals = Some(signals);
    live.cell.threads.alarm = alarm;
    let key = fp_key(live.cell.id, live.cell.threads.current().tid);
    with_cell(live, None, key, |abi, cell, cx| abi.wake(cell, cx));
}

/// The signal pending in `live` that ends it once a thread takes it, if any.
fn ends_by(live: &Live) -> Option<u8> {
    let s = live.cell.signals.as_deref()?;
    live.cell.threads.iter().find_map(|t| s.fatal(t.tid))
}

/// Posts `notice` into `live`, out of every CPU: whether a thread of it
/// can run now.
fn post(live: &mut Live, notice: Notice) -> bool {
    let key = fp_key(live.cell.id, live.cell.threads.current().tid);
    with_cell(live, None, key, |abi, cell, cx| {
        abi.notice(cell, cx, notice)
    })
}

/// Delivers what the current thread of `live` (whose key is `key`, see
/// [`fp_key`]) can take now, through the TLB of `gang` when other CPUs may
/// run the cell's code. Returns the signal the cell ends by, if one ends
/// it. After a handler is entered the CPU's FP/SIMD registers no longer
/// hold the thread's state: the caller loads it again ([`fp_enter`]).
#[cold]
#[inline(never)]
pub(super) fn deliver(live: &mut Live, gang: Option<(&Gang, usize)>, key: u64) -> Option<u8> {
    let delivered = with_cell(live, gang, key, |abi, cell, cx| abi.deliver(cell, cx));
    match handled(delivered, key) {
        Delivered::Ends(sig) => Some(sig),
        Delivered::Nothing | Delivered::Handler => None,
    }
}

/// Fires the timer of `live` if it is due while none of its threads runs
/// (task 3.1 of `add-signals`), through the TLB of `gang` when other CPUs
/// may run the cell's code: its signal is posted and the threads it
/// interrupts wake. `key` is a key no thread's FP/SIMD state is under.
#[cold]
#[inline(never)]
pub(super) fn fire_timer(live: &mut Live, gang: Option<(&Gang, usize)>, key: u64) {
    with_cell(live, gang, key, |abi, cell, cx| abi.fire_timer(cell, cx));
}

/// A fault of the current thread of `live` (key `key`) that the kernel
/// does not resolve (design D7): returns whether the thread runs on in its
/// handler; otherwise the cell ends as faulted. As for [`deliver`], the
/// caller loads the thread's FP/SIMD state again.
#[cold]
#[inline(never)]
pub(super) fn fault(
    live: &mut Live,
    gang: Option<(&Gang, usize)>,
    key: u64,
    fault: &user::UserFault,
) -> bool {
    let Some((raised, esr)) = fault.signal() else {
        return false;
    };
    let info = rhizo_cell::signals::Info {
        code: raised.code,
        pid: 0,
        addr: raised.addr,
    };
    let delivered = with_cell(live, gang, key, |abi, cell, cx| {
        abi.fault(cell, cx, raised.sig, info, esr)
    });
    handled(delivered, key) == Delivered::Handler
}

/// A handler entered leaves the CPU's FP/SIMD registers stale, if they
/// held the state of the thread (key `key`) that entered it.
fn handled(delivered: Delivered, key: u64) -> Delivered {
    if delivered == Delivered::Handler && fp_owner() == key {
        set_fp_owner(FP_STALE);
    }
    delivered
}

/// The context a system call of `live`'s current thread (key `key`) has,
/// given to `f` with the cell's handler and the cell. Once `f` dropped a
/// translation, every CPU flushes the cell's tag on its next entry (spec
/// `multi-core`, TLB coherence across CPUs).
fn with_cell<R>(
    live: &mut Live,
    gang: Option<(&Gang, usize)>,
    key: u64,
    f: impl FnOnce(
        &mut Abi,
        &mut Cell,
        &mut Context<
            '_,
            Format,
            DirectMap,
            CellTlb<'_>,
            Metered<'_, KernelFrames>,
            (KernelServices<'_>, CallNet, CellPager<'_, '_>, KernelPages),
        >,
    ) -> R,
) -> R {
    let pt = PageTable::<Format>::from_root(live.cell.root);
    let mut services = KernelServices {
        capture: live.output.as_mut(),
        echo: live.echo,
        random: &mut live.random,
        fp_in_cpu: fp_owner() == key,
        waited: false,
    };
    let (mut tlb, mut pager_tlb) = (CellTlb::new(gang), CellTlb::new(gang));
    let result = sharing(live.shares, || {
        let mut sockets = CallNet::default();
        let mut cx: Context<_, _, _, _, (_, _, _, _)> = Context {
            pt,
            mem: &mut DirectMap,
            tlb: &mut tlb,
            frames: &mut cell_frames(&live.frames),
            services: &mut services,
            fs: &mut live.fs,
            net: &mut sockets,
            deadline: None,
            pager: &mut CellPager(&mut live.demand, &mut pager_tlb, &live.frames),
            pages: &mut KernelPages,
        };
        f(&mut live.abi, &mut live.cell, &mut cx)
    });
    // Unlike after a system call, this CPU is not left out: the cell's
    // tables may not be loaded here yet, and a flush per CPU then missed its
    // tag. In a gang this comes after `Gang::hold_others`, which counted
    // this CPU as flushed, and before the end of the section lets the others
    // back in: none can set its bit in between.
    if !user::TLB_FLUSH_IS_BROADCAST && (tlb.shrank || pager_tlb.shrank) {
        match gang {
            Some((gang, _)) => gang.clean.store(0, Ordering::SeqCst),
            None => live.clean = 0,
        }
    }
    result
}

/// The frame of the AArch64 return page (design D5): `mov x8, #139` (the
/// number of `rt_sigreturn`) then `svc #0`, where a handler without
/// `SA_RESTORER` returns. One frame for every cell, filled the first time
/// a handler needs it and kept: the kernel holds a reference of its own,
/// and its references credit nothing (as page cache frames), so mapping
/// it costs a cell no memory. 0 until then.
static RETURN_PAGE: Global<u64> = Global::new(0);

/// The return page's frame with a reference for the mapping that takes it;
/// `None` if no frame is left for it.
pub(super) fn return_page() -> Option<u64> {
    RETURN_PAGE.with(|page| {
        if *page == 0 {
            let phys = KernelFrames.alloc()?;
            let mut code = [0u8; FRAME_SIZE as usize];
            code[..4].copy_from_slice(&0xd280_1168u32.to_le_bytes()); // mov x8, #139
            code[4..8].copy_from_slice(&0xd400_0001u32.to_le_bytes()); // svc #0
            DirectMap.write_pages(phys, &code);
            user::sync_code(DirectMap::virt(phys), FRAME_SIZE);
            keep(phys);
            *page = phys;
        }
        KernelFrames.share(*page, PageSize::Small);
        Some(*page)
    })
}
