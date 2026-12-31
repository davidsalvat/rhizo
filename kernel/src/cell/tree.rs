//! The ownership tree of the host's cells (spec `cell-hierarchy`, design D1
//! to D3 of `add-cell-hierarchy`): where each cell goes when it is made,
//! its domain and its number there, and what its end does to its subtree.

mod admit;
mod operate;
mod restored;

use super::shares::{Joins, To};
use super::*;
pub(in crate::cell) use admit::*;
use alloc::string::String;
pub(in crate::cell) use operate::by_steps;
use rhizo_cap::{Actor, Egress, Ended, Error as TreeError, HOST, Limits, Spec, Standing, Tree};
use rhizo_control::audit::Kind;
use rhizo_sched::fair::Told;

/// Sockets and cells the reserved roots hold.
#[cfg(feature = "ktest")]
pub fn reserved() -> (u32, u32) {
    let now = |n: &AtomicU32| n.load(Ordering::Relaxed);
    (now(&RESERVED_SOCKETS), now(&RESERVED_CELLS))
}

/// The CPU time counted for cell `id` ([`Host::each_count`]).
struct Count {
    id: u32,
    ns: u64,
    /// Whether this pass found its count.
    found: bool,
}

/// Audits the end of `cell`, whose policy was `promote`, with its parent.
pub(super) fn tell_unkept(cell: u32, why: &str) {
    let detail = alloc::format!("not kept at its parent's end: {why}");
    crate::audit::caused(Kind::Ended, cell, 0, detail.as_bytes());
}

/// Audits the promotion of `cell` at its parent's end, if it is to under
/// its capped ancestor `to` and not to the host.
pub(super) fn tell_kept(cell: u32, to: u32) {
    if to != HOST {
        let detail = alloc::format!(
            "under cell {to}, whose CPU cap or set it stays in, at its parent's end"
        );
        crate::audit::caused(Kind::Moved, cell, 0, detail.as_bytes());
    }
}

impl Host {
    /// The tree of this host's cells.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn tree(&self) -> &Tree {
        self.tree.get()
    }

    /// The domain of cell `id` (live, suspended or a template): what kernel
    /// state shared between cells is keyed by (`rhizo_cap::Node::domain`).
    pub fn domain(&self, id: u32) -> Option<u32> {
        self.tree.get().domain(id)
    }

    /// Makes `next` the next number of cell `id`'s domain.
    #[cfg(feature = "ktest")]
    pub fn set_next_number(&mut self, id: u32, next: u32) {
        let domain = self.domain(id).expect("a cell");
        self.tree_mut(|t| t.set_next_number(domain, next));
    }

    /// Enters `cell`, new and not yet run, as the root of a new domain, its
    /// number 1 (`getpid`, spec `linux-abi`); `false` if the tree has no
    /// room.
    pub(super) fn enter_root(&mut self, cell: &mut Cell) -> bool {
        // A new cell is no reserved root: the tree refuses it past the room
        // of the kernel's cell table reserved roots leave ([`table_room`]).
        let spec = Spec {
            limits: root_limits(&cell.quota),
            ..Spec::default()
        };
        let Ok(ready) = self.ready(1, true, |_| Joins::ROOT) else {
            return false;
        };
        let Ok(pid) = self.tree_mut(|t| t.add_root(cell.id, spec, 0)) else {
            return false;
        };
        cell.renumber(pid);
        cell.domain = cell.id;
        self.reshare(ready, [Told::Placed(cell.id)].into_iter());
        true
    }

    /// Enters `child`, made at live cell `parent`'s request and not yet run,
    /// as its child with `spec` (design D14 of `add-cell-hierarchy`, a cell
    /// asking for a child): its limits carved from the parent's free
    /// budget, its policies within the parent's, and the exposure check
    /// passed (design D8). It takes its number and domain there, and its
    /// quota from its limits; a cell that never ran (`fresh`) numbers its
    /// thread the same. With `module`, it is a module child, carved from
    /// the parent's module budget (design D3 of `add-cell-modules`).
    /// Refused as the tree refuses it, changing nothing.
    pub(super) fn enter_child(
        &mut self,
        child: &mut Live,
        parent: u32,
        spec: Spec,
        fresh: bool,
        module: bool,
    ) -> Result<(), TreeError> {
        let id = child.cell.id;
        if module {
            self.count_module_rooms(parent);
        }
        let used = self.usage(parent);
        let by = Actor::Cell(parent);
        let capped = self.tree.get().cap_below(parent, spec.cpu_max);
        let capped = usize::from(capped != u32::MAX);
        // A cell with a child shares by weight.
        let ready = self.ready(1, false, move |h| Joins {
            to: h.joining(parent, 1),
            capped,
            plain: false,
            own: h.left(parent, used),
            within: h.is_limited(parent),
            ..Joins::ROOT
        })?;
        let was = match module {
            true => None,
            false => self.narrow(parent, spec.limits.memory)?,
        };
        self.tree_mut(|t| match module {
            true => t.add_module(id, parent, spec, by),
            false => t.add_child(id, parent, spec, by, &|_| used),
        })
        .inspect_err(|e| {
            self.widen(parent, was);
            told(*e, parent);
        })?;
        let tree = self.tree.get();
        let (Some(n), Some((own, budget))) = (tree.get(id), tree.own_with_modules(id)) else {
            unreachable!("just entered");
        };
        let Standing {
            pid: Some(pid),
            domain,
            ..
        } = tree.standing(n)
        else {
            unreachable!("numbered as it entered");
        };
        if !self.handles_admit(tree, &[id]) {
            self.leave_child(child);
            return Err(TreeError::Denied);
        }
        let cell = &mut child.cell;
        match fresh {
            true => cell.renumber(pid),
            false => cell.pid = pid,
        }
        cell.domain = domain;
        let q = &mut cell.quota;
        (q.memory, q.cpu_ns, q.sockets) = (own.memory, own.cpu_ns, own.sockets);
        let q = cell.quota;
        let more =
            child.frames.move_limit(q.frames()) + child.frames.move_budget(budget / FRAME_SIZE, 0);
        child.fs.set_limits(q.files() as usize, q.sockets as usize);
        let more = more + self.sync_up(parent);
        self.put_aside(more);
        self.reshare(ready, [Told::Placed(id)].into_iter());
        Ok(())
    }

    /// Takes cell `id`, entered by [`enter_child`](Self::enter_child) and
    /// never run, out of the tree again, giving its parent its budget back.
    pub(super) fn leave_child(&mut self, child: &Live) {
        let id = child.cell.id;
        let parent = self.tree.get().get(id).map_or(HOST, |n| n.parent());
        let _ = self.tree_mut(|t| t.end(id, 0, &mut fresh_domain)); // a leaf
        self.take_back(child, parent);
        if self.by_weight {
            self.end_told((id, parent), (HOST, HOST), &Ended::default());
            self.reshare_ended();
        }
    }

    /// Enters cell `id`, not yet run, as a process that live cell `by`, a lead
    /// or a process of `crew`, asked for (design D1 of `add-cell-processes`).
    /// It counts nothing of its own.
    pub(super) fn enter_process(&mut self, id: u32, by: u32, crew: &Crew) -> Result<(), u16> {
        let lead = self.tree.get().party(by);
        let ended = crew.with(|c| c.iter().filter(|p| p.end.is_some()).count());
        let used = Limits {
            cells: ended as u32,
            ..Limits::ZERO
        };
        let errno = |e| match e {
            TreeError::NoMemory => asks::ENOMEM,
            _ => asks::EAGAIN,
        };
        let ready = self.ready(1, false, move |h| Joins {
            to: h.joining(lead, 1),
            plain: false,
            own: h.left(lead, used),
            within: true,
            ..Joins::ROOT
        });
        let ready = ready.map_err(errno)?;
        let entered = self.tree_mut(|t| t.add_process(id, by, &|_| used));
        entered.map_err(errno)?;
        self.reshare(ready, [Told::Placed(id)].into_iter());
        Ok(())
    }

    /// Takes process `id`, just [entered](Self::enter_process) and never run,
    /// out of the tree again.
    pub(super) fn leave_process(&mut self, id: u32) {
        let lead = self.tree.get().party(id);
        let _ = self.tree_mut(|t| t.end(id, 0, &mut fresh_domain)); // a leaf
        if self.by_weight {
            self.end_told((id, lead), (HOST, HOST), &Ended::default());
            self.reshare_ended();
        }
    }

    /// Gives `parent` back, in one step, what is set aside for `child`, which
    /// the tree does not have.
    pub(super) fn take_back(&mut self, child: &Live, parent: u32) {
        let more = child.frames.move_limit(u64::MAX) + child.frames.move_budget(0, 0);
        let more = more + self.sync_up(parent);
        self.put_aside(more);
    }

    /// Frames left of cell `id`'s module budget, which its meter sets
    /// aside beside its limit, and those of them for channels of its ended
    /// modules.
    pub(super) fn module_frames(&self, id: u32) -> (u64, u64) {
        let tree = self.tree.get();
        let budget = tree.own_with_modules(id).map_or(0, |o| o.1) / FRAME_SIZE;
        (budget, tree.module_rooms(id).div_ceil(FRAME_SIZE))
    }

    /// Whether cell `id` is a root of the tree.
    pub(super) fn is_root(&self, id: u32) -> bool {
        self.tree.get().get(id).is_some_and(|n| n.is_root())
    }

    /// What cell `id` uses itself, as limits: its frames, CPU time and
    /// sockets while it is live or suspended, nothing otherwise.
    #[inline(always)] // the copy of a root's: no call for nothing
    fn usage(&mut self, id: u32) -> Limits {
        if id == rhizo_cap::HOST {
            return Limits::ZERO; // not a cell (and 0 is no cell's identifier)
        }
        self.with_live(id, |live| Limits {
            memory: live.frames.counted() * FRAME_SIZE,
            cpu_ns: live.cell.cpu_ns,
            sockets: live.fs.look(|t| t.sockets_held()),
            cells: 0,
        })
        .unwrap_or_else(|| {
            let held = self.suspended.iter().find(|s| s.id == id);
            held.map_or(Limits::ZERO, |s| Limits {
                memory: s.frames * FRAME_SIZE,
                cpu_ns: s.cpu_ns,
                sockets: s.sockets,
                cells: 0,
            })
        })
    }

    /// Applies the ends of cells to the tree (design D3): the descendants
    /// that cascade end too (live ones killed, templates dropped, suspended
    /// ones reported killed in [`finished`](Self::finished)), and those
    /// promoted take their new domain and numbers. The CPU time those that
    /// ended used does not go back to the parent with their reservation.
    pub(super) fn settle(&mut self) {
        if self.settling || self.ends.is_empty() {
            return;
        }
        self.settling = true;
        let mut left = false;
        while let Some(end) = self.ends.pop() {
            let node = self.tree.get().get(end.id);
            let at = node.map_or((HOST, false), |n| (n.parent(), n.is_module()));
            left |= match at.0 {
                HOST => self.settle_one(&end, at),
                _ => self.settle_for(&end, at),
            };
        }
        self.settling = false;
        self.release_held();
        if left {
            self.reshare_ended();
        }
        if self.reserved != Limits::ZERO {
            self.refresh_reserved();
        }
    }

    /// Who pays for the end of cell `id`: its parent, or nobody for a root's
    /// (design D1 of `count-ends`).
    pub(super) fn payer(&self, id: u32) -> Actor {
        match self.tree.get().get(id).map(|n| n.parent()) {
            None | Some(HOST) => Actor::Host,
            Some(parent) => Actor::Cell(parent),
        }
    }

    /// [`settle_one`](Self::settle_one), which the parent pays, and what the
    /// cell took to free.
    fn settle_for(&mut self, end: &End, at: (u32, bool)) -> bool {
        let (by, freed) = (at.0, end.freed);
        if self.walks.in_part {
            // The part is paid for as a whole.
            if freed != 0 {
                self.charge_moved(by, freed);
            }
            return self.settle_one(end, at);
        }
        self.costing_beside(by, freed, |h| h.settle_one(end, at)).0
    }

    /// Applies `end`, of a cell with this parent, a module or not; `false` if
    /// it waits for a walk.
    fn settle_one(&mut self, end: &End, (parent, module): (u32, bool)) -> bool {
        if self.walks.ends && self.ends_later(end) {
            return false;
        }
        let (id, mut used, mut aside) = (end.id, end.cpu_ns, end.aside);

        let weighed = match self.by_weight {
            true => {
                let tree = self.tree.get();
                (tree.root_of(id).unwrap_or(HOST), tree.lender(id))
            }
            false => (HOST, HOST),
        };
        let now = super::budgets::clock();
        let ended = self.tree_mut(|t| t.end(id, now, &mut fresh_domain));
        if self.tree.get().is_walked() {
            let end = End {
                id,
                freed: 0,
                cpu_ns: used,
                aside,
            };
            match &ended {
                // Its node stays, and its charges on its parent, until
                // its walk comes (design D1 of `tree-in-parts`).
                Ok(_) if self.tree.get().get(id).is_some() => {
                    self.walks.died(&end);
                    return false;
                }
                // A walk is open below it, which ends first (D5).
                Err(TreeError::Closing) => {
                    self.walks.wait_above(end);
                    return false;
                }
                _ => {}
            }
        }
        let Ok(ended) = ended else {
            shut_channels(&[id]);
            memory::RESERVE.release(aside);
            return true;
        };
        // Its own went at its end, on any CPU; a change of policy since
        // then gave it one again.
        forget_network(id);
        for &gone in &ended.gone {
            forget_network(gone);
            self.cell_left(gone, Ending::Killed);
            if let Some(at) = self.suspended.iter().position(|s| s.id == gone) {
                let (cpu_ns, held) = self.drop_waiting(at);
                (used, aside) = (used + cpu_ns, aside + held);
                self.forget_signals(gone);
                self.finished.push(Finished {
                    id: gone,
                    ending: Ending::Killed,
                    output: Vec::new(),
                    lost: 0,
                    short: None,
                    cpu_ns: 0,
                    #[cfg(feature = "ktest")]
                    cpus: 0,
                    #[cfg(feature = "ktest")]
                    peak: 0,
                    aside: 0,
                });
            } else if let Some((cpu_ns, held)) = self.remove_template(gone) {
                (used, aside) = (used + cpu_ns, aside + held);
            } else if let Some((live, _)) = self.take_to_end(gone) {
                self.end(live, Ending::Killed);
            }
        }
        // With their last slices.
        if self.by_weight {
            if !ended.owed.is_empty() {
                self.hand_down(&ended.owed);
            }
            self.end_told((id, parent), weighed, &ended);
        }
        // Those live until now, and those that ended before their
        // parent and were not looked at yet.
        if !ended.gone.is_empty() {
            self.ends.retain(|e| {
                let gone = ended.gone.binary_search_by(|g| e.id.cmp(g)).is_ok();
                if gone {
                    (used, aside) = (used + e.cpu_ns, aside + e.aside);
                }
                !gone
            });
        }
        if used > 0 && parent != HOST {
            self.tree_mut(|t| t.spend(parent, module, used));
        }
        for &(cell, why) in &ended.unfit {
            tell_unkept(cell, why);
        }
        // Their former ancestors are no longer their trusted base: a
        // subtree whose handles would now break an exposure ceiling
        // (design D8), or whose check passes the bound of work the
        // promotions share (D10 of `park-idle-cells`), ends, as a
        // promotion asked for is refused.
        let mut refused = ended.refused;
        self.handles_admit_promoted(&ended.promoted, &mut refused);
        if refused.len() > 1 {
            refused.sort_unstable();
        }
        for &root in &ended.promoted {
            self.pause_if_stopped(root);
            self.adds_moved(root);
            let sub = self.tree.get().subtree(root).unwrap_or_default();
            // Under an ancestor with a CPU cap or an exclusive set it
            // stays in its domain (design D3 of `bound-promotion`).
            let to = self.tree.get().get(root).map_or(HOST, |n| n.parent());
            tell_kept(root, to);
            let admitted = refused.binary_search(&root).is_err();
            for cell in sub {
                let more = self.sync(cell);
                memory::RESERVE.add(more);
                // It left its domain (design D21): a cell that cannot
                // take private copies of what it shared there ends,
                // suspended or not.
                let kept = !admitted
                    || to != HOST
                    || self.unshare(cell, Needs::Unasked) && self.own_all_files(cell);
                if !kept {
                    tell_unkept(cell, "no memory for its own copies");
                }
                if !admitted || !kept {
                    self.end_node(cell);
                }
            }
        }
        // Its parent got its reservation back, less promoted ones: what
        // was still set aside for those that ended goes in the same step.
        let more = match any_handles() {
            true => self.sync_up_with_channels((id, &ended.gone), (parent, module)),
            false => self.sync_up(parent),
        };
        // A parent that ended too got nothing: its own end, whose record
        // `sync_up` found, gives all of it to the next one up.
        if aside != 0 {
            let end = self.ends.iter_mut().find(|e| e.id == parent);
            if let Some(kept) =
                end.map_or_else(|| self.walks.aside_of(parent), |e| Some(&mut e.aside))
            {
                *kept += core::mem::take(&mut aside);
            }
        }
        memory::RESERVE.add(more - aside as i64);
        #[cfg(feature = "ktest")]
        MOST_FREE.fetch_max(memory::free_for_cells(), Ordering::Relaxed);
        true
    }

    /// [`sync_up`](Self::sync_up) for `to.0`, to whose limit those of cell
    /// `ended.0` and its descendants `ended.1` went back, or to its module
    /// budget (`to.1`): it counts from the same step on the channels they
    /// made (design D1 and D5 of `channels-outlive-their-creator`). Without
    /// anybody to count them they take no more messages.
    #[inline(never)]
    fn sync_up_with_channels(&mut self, ended: (u32, &[u32]), (to, module): (u32, bool)) -> i64 {
        let all = || ended.1.iter().copied().chain([ended.0]);
        let mut hand_on = || {
            with_net(|net| {
                let channels = net.channels_mut();
                all().map(|c| channels.hand_on(c, to, module)).sum::<u32>()
            })
        };
        if to == HOST || self.templates.iter().any(|(c, ..)| c.id == to) {
            all().for_each(|c| shut_channels(&[c]));
        } else if module {
            // Without memory to note them, as without a parent.
            let live = self.tree.get().module_rooms(to) != 0 || {
                let made = with_net(|net| all().any(|c| net.channels().owned(c) != 0));
                made && self.tree_mut(|t| t.set_module_rooms(to, 1)).is_ok()
            };
            match live {
                true => {
                    hand_on();
                    self.count_module_rooms(to);
                }
                false => all().for_each(|c| shut_channels(&[c])),
            }
        } else {
            let more = self.sync_with(to, Some(&mut hand_on));
            // It ended too: they go on with its own end.
            hand_on();
            let above = self.tree.get().get(to).map_or(HOST, |n| n.parent());
            return more + self.sync_up(above);
        }
        self.sync_up(to)
    }

    /// Counts again what the channels of cell `id`'s ended modules hold of its
    /// module budget: one that ends tells nobody.
    pub(super) fn count_module_rooms(&mut self, id: u32) {
        if self.tree.get().module_rooms(id) != 0 {
            let n = with_net(|net| net.channels().in_budget(id));
            let rooms = u64::from(n) * rhizo_cap::ROOM;
            // It is noted already: that takes no memory.
            let _ = self.tree_mut(|t| t.set_module_rooms(id, rooms));
        }
    }

    /// Gives cell `id` (live or a template) what its node says: its number,
    /// domain, and as its quotas what it may use itself (its limits less its
    /// children's reservations). A suspended one gets them at its resume;
    /// what is set aside for it follows once the caller adds what this
    /// returns to the [`RESERVE`](memory::RESERVE), in one step with what
    /// the other cells of the same change return.
    #[must_use]
    pub(super) fn sync(&mut self, id: u32) -> i64 {
        self.sync_with(id, None)
    }

    /// [`sync`](Self::sync), the cell counting besides, for its queues, the
    /// room of as many channels as `more` says. It is called while the cell
    /// does not run, which so takes back no room of a channel that ends
    /// before that room is counted for it; not at all if the cell ended.
    fn sync_with(&mut self, id: u32, mut more: Option<&mut dyn FnMut() -> u32>) -> i64 {
        let mut rooms = || (more.as_mut()).map_or(0, |more| u64::from(more()) * rhizo_cap::ROOM);
        let tree = self.tree.get();
        let (Some(n), Some((own, budget))) = (tree.get(id), tree.own_with_modules(id)) else {
            return 0;
        };
        let Standing { pid, domain, .. } = tree.standing(n);
        let Some(pid) = pid else {
            return 0; // its promotion's walk numbers it, then syncs it
        };
        // Of a lead and its processes the crew has the numbers (design D8 of
        // `add-cell-processes`).
        let pid = match n.procs() {
            false => pid,
            true if n.mode() == rhizo_cap::Mode::Crew => {
                // Its limits are its lead's.
                self.with_live(id, |live| live.cell.domain = domain);
                return 0;
            }
            true => LEAD,
        };
        let budget = budget / FRAME_SIZE;
        let held = tree.module_rooms(id).div_ceil(FRAME_SIZE);
        let apply = |cell: &mut Cell| {
            (cell.pid, cell.domain) = (pid, domain);
            let q = &mut cell.quota;
            (q.memory, q.cpu_ns, q.sockets) = (own.memory, own.cpu_ns, own.sockets);
        };
        let still = if let Some((cell, ..)) = self.templates.iter_mut().find(|(c, ..)| c.id == id) {
            apply(cell);
            // A root's pages are the host's, also once it is a child.
            Some((0, 0, n.is_root()))
        } else if let Some(s) = self.suspended.iter_mut().find(|s| s.id == id) {
            s.resized = true;
            Some((s.first.0, s.queues, false))
        } else {
            None
        };
        if let Some((used, queues, root_template)) = still {
            let limit = own.memory / FRAME_SIZE;
            let moved = match self.held_aside.iter().find(|h| h.0 == id) {
                Some((_, meter)) => meter.move_limit(limit) + meter.move_budget(budget, held),
                None if limit < Quota::NONE.frames() && !root_template => {
                    let meter = Meter::new(used, u64::MAX);
                    meter.bring_queues(0, queues);
                    if let Some(s) = self.suspended.iter_mut().find(|s| s.id == id) {
                        s.frames = used;
                        meter.expect(s.first.1, 0);
                    }
                    let more = meter.move_limit(limit) + meter.move_budget(budget, held);
                    self.held_aside.push((id, meter));
                    more
                }
                None => 0,
            };
            let Some(s) = self.suspended.iter_mut().find(|s| s.id == id) else {
                return moved;
            };
            let bytes = rooms();
            (s.heap, s.queues) = (s.heap + bytes, s.queues + bytes);
            return match self.held_aside.iter().find(|h| h.0 == id) {
                Some((_, meter)) if bytes != 0 => {
                    let more = meter.take_on(bytes);
                    s.frames = meter.used();
                    moved + more
                }
                _ => moved,
            };
        }
        let bundling = self.bundling;
        // The first limit of a root was counted as it was admitted.
        let mut counted = n.is_root() || own.memory / FRAME_SIZE >= Quota::NONE.frames();
        loop {
            let more = self.with_live(id, |live| {
                if !counted && live.counts_first() {
                    return None;
                }
                if !bundling
                    && live.cell.domain != domain
                    && live.rare.crew.is_none()
                    && let Some(s) = live.cell.signals.as_deref_mut()
                {
                    signals::moved(s, &[(live.cell.pid, pid)]);
                }
                apply(&mut live.cell);
                let q = live.cell.quota;
                let limited = |frames: u64| frames < Quota::NONE.frames();
                let (was, is) = (limited(live.frames.limit()), limited(q.frames()));
                if is && !was {
                    if let Some(lazy) = &mut live.demand.lazy {
                        // Its first limit counts the pages not restored yet.
                        lazy.count_in(&live.frames);
                    }
                    // A parked cell's tables are free: a limit sets them aside.
                    live.frames
                        .set_used((live.frames.used()).saturating_sub(park::counted_tables(live)));
                    live.frames.expect_tables(park::tables(live));
                }
                let mut more =
                    live.frames.move_limit(q.frames()) + live.frames.move_budget(budget, held);
                if was && !is {
                    // As if it had been parked without a limit.
                    live.frames
                        .set_used(live.frames.used() + park::counted_tables(live));
                }
                match rooms() {
                    0 => {}
                    bytes => more += live.frames.take_on(bytes),
                }
                live.fs.set_limits(q.files() as usize, q.sockets as usize);
                if has_policies() {
                    let left = live.fs.sockets_left();
                    with_net(|net| net.limit_closing_of(id, left));
                }
                Some(more)
            });
            match more {
                Some(None) => self.count_first(id),
                more => return more.flatten().unwrap_or(0),
            }
            counted = true;
        }
    }

    /// [`sync`](Self::sync) for cell `id` and each of its ancestors.
    #[must_use]
    fn sync_up(&mut self, mut id: u32) -> i64 {
        let mut more = 0;
        while id != HOST {
            more += self.sync(id);
            id = self.tree.get().get(id).map_or(HOST, |n| n.parent());
        }
        more
    }

    /// Sets the limits of cell `id` from the host, for its memory, CPU time
    /// and sockets from `quota` and its descendants from `cells`; the cell
    /// may then use them less its children's reservations. `false` if they
    /// do not fit its parent's budget or its children's reservations.
    pub(super) fn set_limits_from(&mut self, id: u32, quota: &Quota, cells: Option<u32>) -> bool {
        let Some(n) = self.tree.get().get(id) else {
            return false;
        };
        let limits = Limits {
            cells: cells.unwrap_or(n.limits().cells),
            ..root_limits(quota)
        };
        // What it holds already stays (spec `isolation`): only its children
        // count against the new limits.
        let (root, module, parent) = (n.is_root(), n.is_module(), n.parent());
        if module {
            self.count_module_rooms(parent);
        }
        let used = self.usage(parent);
        if root && !self.admits_root(id, limits) {
            return false;
        }
        let usage = |c: u32| if c == id { Limits::ZERO } else { used };
        let set = |t: &mut Tree| t.set_limits(id, limits, Actor::Host, &usage);
        if self.set_narrowed(id, limits, set).is_err() {
            self.put_aside(0);
            return false;
        }
        let more = self.sync_up(id);
        self.put_aside(more);
        if root {
            self.refresh_reserved();
        }
        true
    }
}
