//! Delivering signals to a cell's threads (change `add-signals`, design D4
//! and D5): on the slow paths only, the start of a thread's turn on a CPU,
//! a call that made a signal deliverable (`Outcome::Signal`) and a timer
//! interrupt, never on the return of an ordinary call. What a delivery
//! does is `rhizo-abi`'s; this file gives it the cell's memory and keeps
//! the CPU's FP/SIMD registers in step. It also holds the AArch64 return
//! page.

use super::*;
use rhizo_abi::Delivered;
use rhizo_cell::signals::{Notice, Notices, SIGKILL};
use rhizo_hal::PhysicalMemory;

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
/// they have their tables again (`park::Unparked::Kept`); oldest first.
static KEPT: Global<Vec<Notice>> = Global::new(Vec::new());

/// Whether [`KEPT`] holds a notice: one load where a parked cell gets its
/// tables back.
static KEPT_ANY: AtomicBool = AtomicBool::new(false);

/// Notices dropped because [`KEPT`] was full: within the senders' own
/// bounds per domain and per target, or with no room left in the heap.
pub(super) static KEPT_DROPPED: AtomicU64 = AtomicU64::new(0);

/// Whether notices are kept for cell `id`.
pub(super) fn has_kept(id: u32) -> bool {
    KEPT_ANY.load(Ordering::Acquire) && KEPT.with(|k| k.iter().any(|n| n.target == id))
}

/// Keeps `n` for its parked target, within the bounds of the senders'
/// table: a standard signal already kept for the same thread merges with
/// it, at most [`DIRECTED_MAX`] naming a thread or real-time per target
/// and [`DOMAIN_NOTICES_MAX`] per sending domain. Past them, or with no
/// room in the heap, it is dropped and counted in [`KEPT_DROPPED`].
fn keep_notice(n: Notice) {
    use rhizo_cell::signals::{DIRECTED_MAX, DOMAIN_NOTICES_MAX, realtime};
    let kept = KEPT.with(|k| {
        let rt = realtime(n.sig);
        if let Some(m) = k
            .iter_mut()
            .find(|m| !rt && (m.target, m.tid, m.sig) == (n.target, n.tid, n.sig))
        {
            m.info = n.info;
            return true;
        }
        let directed = |m: &Notice| m.target == n.target && (m.tid != 0 || realtime(m.sig));
        let fits = !((n.tid != 0 || rt)
            && k.iter().filter(|m| directed(m)).count() >= DIRECTED_MAX)
            && k.iter().filter(|m| m.domain == n.domain).count() < DOMAIN_NOTICES_MAX
            && k.try_reserve(1).is_ok();
        if fits {
            k.push(n);
            KEPT_ANY.store(true, Ordering::Release);
        }
        fits
    });
    if !kept {
        KEPT_DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

/// Posts the notices kept for `live`, which has its tables again, oldest
/// first: whether a thread of it can run now.
#[cold]
#[inline(never)]
pub(super) fn post_kept(live: &mut Live) -> bool {
    let id = live.cell.id;
    let mine = KEPT.with(|k| {
        let mut mine = Vec::new();
        k.retain(|n| {
            let other = n.target != id;
            if !other {
                mine.push(*n);
            }
            other
        });
        KEPT_ANY.store(!k.is_empty(), Ordering::Release);
        mine
    });
    let mut runs = false;
    for notice in mine {
        runs |= post(live, notice);
    }
    runs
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

impl Host {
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
        if KEPT_ANY.load(Ordering::Acquire) {
            self.forget_kept();
        }
    }

    /// Drops the notices kept for cells that ended before they could take
    /// them.
    #[cold]
    #[inline(never)]
    fn forget_kept(&mut self) {
        let mut kept = KEPT.with(core::mem::take);
        kept.retain(|n| self.locked(|s| s.sched.find(n.target).is_some()));
        KEPT.with(|k| {
            // Kept meanwhile: none, on this CPU, which alone keeps them.
            kept.append(k);
            KEPT_ANY.store(!kept.is_empty(), Ordering::Release);
            *k = kept;
        });
    }

    /// Posts `notice` into its target: a live one is taken out of the
    /// scheduler and filed again, runnable if a thread of it can run now;
    /// a suspended one keeps it for its resume, within the bounds of
    /// [`Held`](rhizo_cell::signals::Held); any other target is gone, and
    /// the notice with it.
    ///
    /// A parked one whose tables do not fit (change `park-idle-cells`)
    /// stays parked: a notice that wakes none of its threads is posted
    /// into its records, which needs no tables, and ends it if it is
    /// `SIGKILL`; one that wakes a thread is kept, and the cell runs next,
    /// to get it with its tables ([`post_kept`]), or end as a fault if
    /// they still do not fit, as it would at its deadline.
    fn post_notice(&mut self, notice: Notice) {
        if self.suspended.contains(&notice.target) {
            self.held_signals.hold(notice);
        } else if let Some((mut live, wake)) = self.take_to_end(notice.target) {
            let mut runs = false;
            match park::unpark(&mut live) {
                park::Unparked::Refused if notice.sig == SIGKILL => {
                    self.end(live, Ending::Signal(SIGKILL.into()));
                    return;
                }
                park::Unparked::Refused
                    if has_kept(live.cell.id) || live.abi.notice_wakes(&live.cell, &notice) =>
                {
                    keep_notice(notice);
                    self.requeue(live, None);
                    return;
                }
                park::Unparked::Refused | park::Unparked::Back => {}
                park::Unparked::Kept => runs = post_kept(&mut live),
            }
            runs |= post(&mut live, notice);
            self.requeue(live, if runs { None } else { wake });
        }
    }

    /// Posts the signals held for suspended cell `origin` into `live`,
    /// just resumed from it and not yet scheduled.
    #[cold]
    #[inline(never)]
    pub(super) fn post_held(&mut self, origin: u32, live: &mut Live) {
        for notice in self.held_signals.take(origin) {
            post(live, notice);
        }
    }

    /// Whether live cell or template `id` holds a cell handle's descriptor
    /// opened with `O_PATH`, which no snapshot records before format
    /// version 20: [`suspend`](Self::suspend) and
    /// [`template_snapshot`](Self::template_snapshot) refuse it.
    #[cfg_attr(
        not(any(feature = "control", feature = "ktest")),
        allow(dead_code, reason = "used by the control kernel and in-kernel tests")
    )]
    pub fn holds_handle_fds(&mut self, id: u32) -> bool {
        match self.templates.iter().find(|(c, ..)| c.id == id) {
            Some((_, fs, _)) => fs.holds_handle_fds(),
            None => self.with_live(id, |l| l.fs.holds_handle_fds()) == Some(true),
        }
    }

    /// Suspended cell `id` is gone: so are the signals held for it.
    pub(super) fn forget_signals(&mut self, id: u32) {
        if !self.held_signals.is_empty() {
            self.held_signals.take(id);
        }
    }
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
/// given to `f` with the cell's handler and the cell.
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
            KernelServices<'_>,
        >,
    ) -> R,
) -> R {
    let pt = PageTable::<Format>::from_root(live.cell.root);
    let mut services = KernelServices {
        capture: live.output.as_mut(),
        echo: live.echo,
        random: &mut live.random,
        fp_in_cpu: fp_owner() == key,
    };
    let (mut tlb, mut pager_tlb) = (CellTlb::new(gang), CellTlb::new(gang));
    sharing(live.shares, || {
        let mut sockets = CallNet::default();
        let mut cx = Context {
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
    })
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
