//! Admission: what the host has free for a root, a copy or a child, and what it sets aside.

use super::*;

/// A fresh domain identifier: from the cells' own counter, so never 0 and
/// never one another domain had in this boot.
pub(in crate::cell) fn fresh_domain() -> u32 {
    let next = |id: u32| id.checked_add(1);
    NEXT_ID
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, next)
        .expect("more promotions than cells")
}

/// Sockets the reserved roots of every host hold (design D4 of
/// `add-cell-hierarchy`, roots and admission): the sum of their socket
/// limits, at most half of `rhizo_net::SOCKETS_MAX` (a connection costs
/// two sockets).
pub(in crate::cell) static RESERVED_SOCKETS: AtomicU32 = AtomicU32::new(0);

/// Cells the reserved roots of every host hold: one each with its
/// descendant limit, at most `rhizo_cap::limits::CELLS_MAX`.
pub(in crate::cell) static RESERVED_CELLS: AtomicU32 = AtomicU32::new(0);

/// Most sockets the reserved roots may hold together.
pub(super) const RESERVED_SOCKETS_MAX: u64 = (rhizo_net::SOCKETS_MAX / 2) as u64;

/// The limits of a root with `quota`.
pub(super) fn root_limits(quota: &Quota) -> Limits {
    Limits {
        memory: quota.memory,
        cpu_ns: quota.cpu_ns,
        sockets: quota.sockets,
        cells: u32::MAX,
    }
}

/// What the kernel's table of cells has for roots without a memory
/// limit: all of it less what reserved roots hold, used or not (design D4,
/// the table partitioned). The tree refuses such roots past it, and
/// copies of them, all or none ([`Tree::set_room`]); every other cell is a
/// reserved root or below one, within what it reserved.
pub(in crate::cell) fn table_room() -> u32 {
    rhizo_cap::limits::CELLS_MAX.saturating_sub(RESERVED_CELLS.load(Ordering::Relaxed))
}

/// Records that a cell was refused, near cell `at`, because the domain has
/// no number left for it (change `bound-domain-numbers`): the caller hears
/// of it as of memory, which it is not. Out of line: no copy made comes
/// here.
#[cold]
#[inline(never)]
pub(super) fn told(e: TreeError, at: u32) {
    if e == TreeError::NoNumber {
        let detail = b"refused: the domain has given its last cell number";
        crate::audit::caused(Kind::Tree, at, 0, detail);
    }
}

/// See [`Host::most_free_between_ends`].
#[cfg(feature = "ktest")]
pub(super) static MOST_FREE: AtomicU64 = AtomicU64::new(0);

impl Host {
    /// Runs `f`, which takes the identifiers of what cell `by` asked for, and
    /// counts those it took, whether it then failed or not: what fails
    /// before it takes one can be asked for without end and uses up nothing.
    /// Not run, and the refusal recorded, once the cell's domain and those it
    /// shares its count with have their part of what is left
    /// ([`Tree::may_ask`]).
    pub(in crate::cell) fn taking_id<R>(
        &mut self,
        by: u32,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Result<R, TreeError> {
        let given = NEXT_ID.load(Ordering::Relaxed);
        let left = ASKED_IDS.saturating_sub(given);
        let family = self.tree_room(|t| t.may_ask(by, left));
        if family == Err(TreeError::Budget) {
            let detail = b"refused: its domain asked for its part of the identifiers left";
            crate::audit::caused(Kind::Tree, by, 0, detail);
        }
        let got = family.map(|family| {
            let r = f(self);
            let took = NEXT_ID.load(Ordering::Relaxed) - given;
            self.tree_room(|t| t.took(family, took));
            r
        });
        if given >= ASKED_IDS / 4 * 3 && !ASKED_TOLD.load(Ordering::Relaxed) {
            self.tell_asked(given);
        }
        got
    }

    /// Records, once, that three quarters of the identifiers cells can ask
    /// for are used, `given` in all, and by whom most.
    #[cold]
    #[inline(never)]
    pub(super) fn tell_asked(&self, given: u32) {
        let Some(asked) = self.tree.get().asked_most() else {
            return;
        };
        let rest = u64::from(given).saturating_sub(asked.all);
        let detail = alloc::format!(
            "three quarters of the identifiers for what cells ask are used: most by this root and the domains on its count, {}; {rest} by the host and ended domains",
            asked.most
        );
        // Not among what cells cause, which may have filled their part of the
        // ring: there is one of it. Told again if it was dropped.
        let told = crate::audit::recorded(Kind::Tree, asked.root, 0, detail.as_bytes());
        ASKED_TOLD.store(told, Ordering::Relaxed);
    }

    /// Whether the kernel can take reserved roots holding `more` than they
    /// do (design D4, roots and admission): memory that cells can take now,
    /// less what is set aside for other reserved domains (the kernel's
    /// caches dropped if need be), sockets within half of the kernel's and
    /// cells within its cell table, beside the roots without a memory limit
    /// in it. The memory is set aside at once, until
    /// [`put_aside`](Self::put_aside), which the caller calls whatever
    /// comes of it.
    pub(super) fn admits(&mut self, more: Limits) -> bool {
        debug_assert_eq!(self.admitted, 0, "admitted, and never put aside");
        let sockets = u64::from(RESERVED_SOCKETS.load(Ordering::Relaxed)) + u64::from(more.sockets);
        let cells = u64::from(RESERVED_CELLS.load(Ordering::Relaxed))
            + u64::from(self.tree.get().unreserved())
            + u64::from(more.cells);
        sockets <= RESERVED_SOCKETS_MAX
            && cells <= u64::from(rhizo_cap::limits::CELLS_MAX)
            && (more.memory == 0 || {
                closing_gives_way(more.memory);
                let fits = admit(more.memory);
                if fits {
                    self.admitted += more.memory.div_ceil(FRAME_SIZE) as i64;
                }
                fits
            })
    }

    /// Adds `more`, what meters set aside from now on, to the
    /// [`RESERVE`](memory::RESERVE), in one step with giving back what an
    /// [admission](Self::admits) set aside for them. 0: nothing came of it.
    pub(in crate::cell) fn put_aside(&mut self, more: i64) {
        memory::RESERVE.add(more - core::mem::take(&mut self.admitted));
    }

    /// Before the tree gives `bytes` of memory out of the limit of cell `id`
    /// to another: lowers the limit of a lead by as much, for its processes
    /// take from it meanwhile (design D5 of `add-cell-processes`). What that
    /// leaves out stays set aside until [`put_aside`](Self::put_aside).
    /// Returns the frames its limit was, for [`widen`](Self::widen); the
    /// tree's refusal if they use too much of it.
    pub(super) fn narrow(&mut self, id: u32, bytes: u64) -> Result<Option<u64>, TreeError> {
        match self.tree.get().has_procs(id) {
            true if bytes > 0 => self.narrow_lead(id, bytes),
            _ => Ok(None),
        }
    }

    #[cold]
    #[inline(never)]
    fn narrow_lead(&mut self, id: u32, bytes: u64) -> Result<Option<u64>, TreeError> {
        let own = self.tree.get().own(id).map_or(0, |own| own.memory);
        // More than there is, or no limit at all, is the tree's to refuse.
        let Some(own) = own.checked_sub(bytes) else {
            return Ok(None);
        };
        let limit = own / FRAME_SIZE;
        let narrowed = self.with_live(id, |l| {
            let account = l.frames.account()?;
            let was = account.frames().1;
            Some(account.move_limit(limit).map(|_| was))
        });
        match narrowed.flatten() {
            // Suspended, or before its first process: nobody takes meanwhile.
            None => Ok(None),
            Some(None) => Err(TreeError::Budget),
            Some(Some(was)) => {
                self.admitted += was as i64 - limit as i64;
                Ok(Some(was))
            }
        }
    }

    /// The tree refused what the limit of cell `id` was
    /// [narrowed](Self::narrow) for: it is what it `was` again.
    pub(super) fn widen(&mut self, id: u32, was: Option<u64>) {
        if let Some(was) = was {
            let more = self.with_live(id, |l| l.frames.move_limit(was));
            self.admitted -= more.unwrap_or(0);
        }
    }

    /// Makes `set`, a change of cell `id`'s limits to `limits`: out of its own
    /// if they are lower, and out of its parent's if they are higher.
    pub(super) fn set_narrowed(
        &mut self,
        id: u32,
        limits: Limits,
        set: impl FnOnce(&mut Tree) -> Result<(), TreeError>,
    ) -> Result<(), TreeError> {
        let n = self.tree.get().get(id).ok_or(TreeError::NotFound)?;
        let (had, parent) = (n.limits().memory, n.parent());
        let (from, bytes) = match had.checked_sub(limits.memory) {
            Some(less) => (id, less),
            None if n.is_module() => (HOST, 0),
            None => (parent, limits.memory - had),
        };
        let was = self.narrow(from, bytes)?;
        self.tree_mut(set).inspect_err(|_| self.widen(from, was))
    }

    /// Enters `copies`, made from cell `source` and not yet run, as its
    /// siblings (design D13): all, or none and `false`. They keep their
    /// threads' identifiers and take new numbers in their domain, never the
    /// source's (design D22).
    // For `cell.fork_us`, which forks with cold caches: called apart, the
    // copy of a template reads about six more cache lines of code. A new
    // compiler or caller can undo it; `cell.fork_insns` hardly shows it.
    #[inline(always)]
    pub(in crate::cell) fn enter_copies(&mut self, source: u32, copies: &mut [Box<Live>]) -> bool {
        // One copy, as most often, needs no list.
        let one = [copies.first().map_or(0, |c| c.cell.id)];
        let many: Vec<u32> = match copies.len() {
            1 => Vec::new(),
            _ => copies.iter().map(|c| c.cell.id).collect(),
        };
        let ids = if copies.len() == 1 {
            &one[..]
        } else {
            &many[..]
        };
        let mut placed = |k: usize, pid, domain| {
            if let Some(copy) = copies.get_mut(k) {
                (copy.cell.pid, copy.cell.domain) = (pid, domain);
            }
        };
        self.add_copies(source, ids, &mut placed)
    }

    /// Adds `ids` to the tree as copies of cell `source`, telling `placed`
    /// each one's number and domain: all, or none and `false`.
    #[inline(never)]
    pub(super) fn add_copies(
        &mut self,
        source: u32,
        ids: &[u32],
        placed: &mut dyn FnMut(usize, u32, u32),
    ) -> bool {
        let parent = self.tree.get().get(source).map_or(0, |n| n.parent());
        let used = self.usage(parent);
        let was = match self.narrow_for_copies(source, parent, ids.len()) {
            Ok(was) => was,
            Err(e) => {
                told(e, source);
                return false;
            }
        };
        let entered = match self.enters(ids.len(), true) {
            false => self.add_copies_ready(source, ids, parent, used, placed),
            true => self
                .tree_mut(|t| t.add_copies(source, ids, &|_| used, placed))
                .inspect_err(|e| told(*e, source))
                .is_ok(),
        };
        if !entered {
            self.widen(parent, was);
        }
        entered
    }

    /// [`narrow`](Self::narrow) of the limit of `parent` for `n` copies of
    /// its child `source`.
    #[inline(always)]
    fn narrow_for_copies(
        &mut self,
        source: u32,
        parent: u32,
        n: usize,
    ) -> Result<Option<u64>, TreeError> {
        if parent == HOST {
            return Ok(None);
        }
        let node = self.tree.get().get(source).filter(|s| !s.is_module());
        let one = node.map_or(0, |s| s.limits().memory);
        self.narrow(parent, one.saturating_mul(n as u64))
    }

    /// After copies of cell `source`, which has a memory limit, entered
    /// the tree (design D4): copies of a root are reserved roots the
    /// kernel's reservations count, with what the source gave its children
    /// back in their own limits; copies of a child are carved from its
    /// parent, which may then use that much less. Out of line: copies of
    /// cells without a memory limit never come here. The copies wipe their
    /// ranges now, within their own limits: without memory for that all are
    /// gone again, and `false`.
    #[cold]
    #[inline(never)]
    pub(in crate::cell) fn copies_entered(
        &mut self,
        source: u32,
        copies: &mut [Box<Live>],
    ) -> bool {
        let parent = self.tree.get().get(source).map_or(HOST, |n| n.parent());
        let mut more = 0;
        for copy in copies.iter_mut() {
            if let Some((own, budget)) = self.tree.get().own_with_modules(copy.cell.id) {
                copy.cell.quota.memory = own.memory;
                more += copy.frames.move_limit(copy.cell.quota.frames());
                more += copy.frames.move_budget(budget / FRAME_SIZE, 0);
            }
        }
        more += self.sync(parent);
        self.put_aside(more);
        let whole = (copies.iter()).all(|c| c.demand.wx.is_empty() || snapshot::wipe_copy(c));
        if !whole {
            for copy in copies {
                self.leave_child(copy);
                Self::discard(copy);
            }
        }
        if parent == HOST {
            self.refresh_reserved();
        }
        whole
    }

    /// Sets aside the memory limit and module budget of copy `id`, just
    /// entered and without a meter yet, in the step in which its parent
    /// loses them; its meter takes them over. Returns the limit in bytes.
    #[cold]
    #[inline(never)]
    pub(super) fn hold_copy(&mut self, id: u32) -> u64 {
        let tree = self.tree.get();
        let parent = tree.get(id).map_or(HOST, |n| n.parent());
        let (own, budget) = tree.own_with_modules(id).unwrap_or((Limits::ZERO, 0));
        let meter = Meter::new(0, u64::MAX);
        let more =
            meter.move_limit(own.memory / FRAME_SIZE) + meter.move_budget(budget / FRAME_SIZE, 0);
        self.held_aside.push((id, meter));
        let more = more + self.sync_up(parent);
        self.put_aside(more);
        self.refresh_reserved();
        own.memory
    }

    /// Whether the kernel can take `n` copies of cell `source`: each copy
    /// of a reserved root is a reserved root holding its limits, admitted
    /// against the kernel's memory, sockets and cell table (design D4).
    /// Copies of other cells take nothing more of the kernel's, but for the
    /// `over` frames each inherits past its limit. Out of
    /// line: only cells with a memory limit, or that had one, come here.
    #[cold]
    #[inline(never)]
    pub(in crate::cell) fn admits_copies(&mut self, source: u32, n: usize, over: u64) -> bool {
        let root = self.tree.get().get(source).filter(|n| n.is_root());
        let mut one = root.map_or(Limits::ZERO, |n| n.limits().reservation());
        one.memory += over * FRAME_SIZE;
        if one == Limits::ZERO {
            return true;
        }
        let n = n as u64;
        self.admits(Limits {
            memory: one.memory.saturating_mul(n),
            cpu_ns: 0,
            sockets: u32::try_from(u64::from(one.sockets) * n).unwrap_or(u32::MAX),
            cells: u32::try_from(u64::from(one.cells) * n).unwrap_or(u32::MAX),
        })
    }

    /// Whether the kernel can take cell `id` as a root with `limits` (a
    /// new root, or one whose limits change), against what it holds now:
    /// a reserved root's memory against what cells can take less what is
    /// set aside for others, its sockets against half of the kernel's and
    /// its descendants against the cell table (design D4, roots and
    /// admission). A root without a memory limit reserves nothing.
    pub(super) fn admits_root(&mut self, id: u32, limits: Limits) -> bool {
        let new = limits.reservation();
        if new == Limits::ZERO {
            return true;
        }
        let old = self
            .tree
            .get()
            .get(id)
            .filter(|n| n.is_root())
            .map_or(Limits::ZERO, |n| n.limits().reservation());
        // Its old limit is whole already, in use or set aside for it, its
        // modules and its children; without one, only what it uses is, and
        // its queues are not until they fill.
        let aside = self.held_by(id);
        if aside.is_none() && new.memory != 0 {
            self.count_first(id);
        }
        let (used, queues, tables) = match aside {
            Some(held) => held,
            None => self
                .with_live(id, |live| {
                    let tables = match live.frames.is_limited() {
                        true => 0,
                        false => park::tables(live),
                    };
                    let used = (live.frames.used()).saturating_sub(park::counted_tables(live));
                    (used, live.frames.queues(), tables)
                })
                .unwrap_or_default(),
        };
        let used = used - queues.div_ceil(FRAME_SIZE);
        let has = used.max(old.memory / FRAME_SIZE);
        let mut more = (new.memory / FRAME_SIZE).saturating_sub(has);
        if new.memory != 0 {
            more = more.max(tables);
        }
        // A root without a memory limit leaves the count of those as it
        // takes its reservation.
        let was = self.tree.get().get(id).is_some_and(|n| n.is_root()) && old == Limits::ZERO;
        self.admits(Limits {
            memory: more * FRAME_SIZE,
            cpu_ns: 0,
            sockets: new.sockets.saturating_sub(old.sockets),
            cells: new
                .cells
                .saturating_sub(old.cells)
                .saturating_sub(u32::from(was)),
        })
    }

    /// The kernel's reservations follow this host's reserved roots, after
    /// a change to them: sockets kept from cells without a memory limit,
    /// and room in the cell table.
    pub(in crate::cell) fn refresh_reserved(&mut self) {
        let now = self.tree.get().reserved_roots();
        let was = core::mem::replace(&mut self.reserved, now);
        if (now.sockets, now.cells) == (was.sockets, was.cells) {
            return;
        }
        let shift = |counter: &AtomicU32, from: u32, to: u32| {
            counter.fetch_add(to.wrapping_sub(from), Ordering::Relaxed);
        };
        shift(&RESERVED_CELLS, was.cells, now.cells);
        shift(&RESERVED_SOCKETS, was.sockets, now.sockets);
        let sockets = RESERVED_SOCKETS.load(Ordering::Relaxed) as usize;
        with_net(|net| net.set_reserved(2 * sockets));
    }

    /// The memory, CPU time and sockets cell `id` may use itself.
    #[cold]
    #[inline(never)]
    pub(in crate::cell) fn own_quota(&self, id: u32) -> (u64, u64, u32) {
        let own = self.tree.get().own(id).unwrap_or(Limits::ZERO);
        (own.memory, own.cpu_ns, own.sockets)
    }

    /// The frames set aside for cell `id`, suspended or a copy being
    /// restored.
    pub(in crate::cell) fn aside(&self, id: u32) -> u64 {
        let of = self.held_aside.iter().find(|h| h.0 == id);
        // A template's is not its copies'.
        let of = of.filter(|_| self.templates.iter().all(|(c, ..)| c.id != id));
        of.map_or(0, |(_, m)| m.held())
    }

    /// For cell `id` without a memory limit, the frames a first one counts,
    /// whether its pages are mapped, still to come or in a snapshot; for a
    /// live cell once [`count_first`](Self::count_first) counted it.
    pub(super) fn counts_at_first(&mut self, id: u32) -> Option<u64> {
        if let Some((used, _, tables)) = self.held_by(id) {
            let limited = self.held_aside.iter().any(|h| h.0 == id);
            return (!limited).then_some(used + tables);
        }
        self.with_live(id, |live| {
            let to_come = live.demand.lazy.as_ref().map_or(0, |l| l.to_count());
            (!live.frames.is_limited() && !live.frames.is_family())
                .then(|| live.frames.used() + to_come)
        })
        .flatten()
    }

    /// The frames a limit counts for suspended cell `id`, the bytes of them
    /// for its queues, and the page tables a first limit sets aside besides.
    pub(super) fn held_by(&self, id: u32) -> Option<(u64, u64, u64)> {
        let s = self.suspended.iter().find(|s| s.id == id)?;
        Some(match self.held_aside.iter().any(|h| h.0 == id) {
            true => (s.frames, s.queues, 0),
            false => (s.first.0, s.queues, s.first.1),
        })
    }

    /// The cell `suspended[at]` is gone. Returns the CPU time it had used
    /// and the frames still set aside for it.
    pub(super) fn drop_waiting(&mut self, at: usize) -> (u64, u64) {
        let Suspended { id, cpu_ns, .. } = self.suspended.swap_remove(at);
        (cpu_ns, self.take_aside(id).map_or(0, |m| m.end()))
    }

    /// The meter that sets memory aside for cell `id`, suspended, a template
    /// or a copy being restored, which nothing does from now on.
    #[cold]
    #[inline(never)]
    pub(in crate::cell) fn take_aside(&mut self, id: u32) -> Option<Meter> {
        let at = self.held_aside.iter().position(|h| h.0 == id)?;
        Some(self.held_aside.swap_remove(at).1)
    }

    /// [`add_copies`](Self::add_copies) when there is something to get
    /// [`ready`](Self::ready): out of the way of every other fork. `parent`,
    /// the source's, uses `used`.
    #[cold]
    #[inline(never)]
    pub(super) fn add_copies_ready(
        &mut self,
        source: u32,
        ids: &[u32],
        parent: u32,
        used: Limits,
        placed: &mut dyn FnMut(usize, u32, u32),
    ) -> bool {
        let n = ids.len();
        let tree = self.tree.get();
        let node = tree.get(source);
        let capped = node.is_some_and(|n| tree.standing(n).cpu_max != u32::MAX);
        let joins = Joins {
            enter: n,
            to: self.joining(source, n),
            capped: usize::from(capped) * n,
            own: self.left(parent, used),
            ..Joins::ROOT
        };
        let Ok(ready) = self.ready_for(joins) else {
            return false;
        };
        let entered = self
            .tree_mut(|t| t.add_copies(source, ids, &|_| used, placed))
            .inspect_err(|e| told(*e, source))
            .is_ok();
        if entered {
            self.reshare(ready, ids.iter().map(|&id| Told::Placed(id)));
        }
        entered
    }

    /// `n` cells joining the domain of cell `with`, or making one of their
    /// own ([`HOST`]).
    pub(super) fn joining(&self, with: u32, n: usize) -> To {
        match self.tree.get().domain(with) {
            Some(domain) => To::Domain(domain, n),
            None => To::New(1, n),
        }
    }

    /// Whether cell `id` has a memory limit.
    pub(in crate::cell) fn is_limited(&self, id: u32) -> bool {
        let own = self.tree.get().own(id);
        own.is_some_and(|own| own.memory != u64::MAX)
    }

    /// What cell `id`, using `used`, may still use of its memory limit,
    /// which is set aside for it; 0 without one. Of a lead's only whether
    /// there is any: its processes may take it while the kernel borrows it.
    pub(super) fn left(&self, id: u32, used: Limits) -> u64 {
        let tree = self.tree.get();
        let left = match tree.own(id) {
            Some(own) if own.memory != u64::MAX => own.memory.saturating_sub(used.memory),
            _ => return 0,
        };
        match tree.has_procs(id) {
            true => left.min(1),
            false => left,
        }
    }

    /// The most frames free for cells after any of the ends applied since
    /// the last call: what another CPU may have seen between two of them.
    #[cfg(feature = "ktest")]
    pub fn most_free_between_ends() -> u64 {
        MOST_FREE.swap(0, Ordering::Relaxed)
    }
}
