//! The host's operations on the tree: placing, moving, limiting and ending its nodes.

use super::*;

/// Bytes the steps of one request may ask of [`memory::spare`]'s part, in
/// all: what a small one takes.
const SPARE: u64 = 1 << 20;

/// `plan`, a part of a change of the tree, with memory set aside for each
/// of its steps in turn, or refused: another CPU never takes it in between.
/// What this CPU holds already stays held.
pub(in crate::cell) fn by_steps<R>(plan: impl FnOnce(rhizo_cap::Room) -> R) -> R {
    memory::beside(|| {
        let mut spare = SPARE;
        let planned = plan(&mut |bytes| {
            memory::release_aside();
            let bytes = bytes as u64;
            if memory::set_aside_step(bytes, false) {
                return true;
            }
            let left = spare.checked_sub(bytes);
            spare = left.unwrap_or(spare);
            left.is_some() && memory::set_aside_step(bytes, true)
        });
        memory::release_aside();
        planned
    })
}

impl Host {
    /// Places cell `id`, which the host just made and which has no
    /// children, under `parent` (`HOST`: as the root of a new domain) with
    /// `spec` (protocol version 4: `run`, `load` and the fork of a
    /// template, design D14 of `add-cell-hierarchy`). Under a parent its
    /// limits are carved from the parent's free budget and its policies
    /// must be within the parent's; as a root, a limit `spec` leaves
    /// unlimited stays what it was. It never takes the number `skip` in
    /// its new domain (a copy's source's, design D22; 0 for none). Refused,
    /// with the cell back where it was, if the tree does not take it.
    ///
    /// Under a parent its CPU time counts from here, as a fork's: what a
    /// loaded file says it used is not the parent's to pay.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn place(&mut self, id: u32, parent: u32, spec: Spec, skip: u32) -> Result<(), TreeError> {
        self.place_used(id, parent, spec, skip)?;
        if parent != HOST {
            if let Some((cell, ..)) = self.templates.iter_mut().find(|(c, ..)| c.id == id) {
                cell.cpu_ns = 0;
            }
            self.with_live(id, |live| live.cell.cpu_ns = 0);
        }
        Ok(())
    }

    /// [`place`](Self::place), the cell keeping the CPU time it used: under
    /// this parent, both loaded from one bundle.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub(in crate::cell) fn place_used(
        &mut self,
        id: u32,
        parent: u32,
        mut spec: Spec,
        skip: u32,
    ) -> Result<(), TreeError> {
        let n = self.tree.get().get(id).ok_or(TreeError::NotFound)?;
        if n.children() > 0 {
            return Err(TreeError::Invalid);
        }
        if parent != HOST && self.tree.get().get(parent).is_none() {
            return Err(TreeError::NotFound);
        }
        // An exclusive CPU set (design D17): CPUs the machine has, never
        // the boot CPU, and none another root's set holds.
        if parent == HOST
            && spec.cpus != 0
            && !crate::cell::shares::set_fits(self.tree.get(), id, spec.cpus)
        {
            // The control kernel audits the refusal as a tree denial.
            return Err(TreeError::Invalid);
        }
        let crew = match spec.procs {
            true => Some(Crew::new(id).ok_or(TreeError::NoMemory)?),
            false => None,
        };
        let old = n.parent();
        // Not numbered yet: its promotion's walk goes on over it.
        let rhizo_cap::Standing {
            pid: Some(old_pid),
            domain,
            ..
        } = self.tree.get().standing(n)
        else {
            return Err(TreeError::Closing);
        };
        let saved = self.tree.get().spec(id).ok_or(TreeError::NotFound)?;
        // Only a cell just made is placed, never a promoted one, whose
        // weight its end here would give back to its lender.
        debug_assert_eq!(self.tree.get().lender(id), HOST);
        if parent == HOST {
            let (l, was) = (&mut spec.limits, saved.limits);
            l.memory = if l.memory == u64::MAX {
                was.memory
            } else {
                l.memory
            };
            l.cpu_ns = if l.cpu_ns == u64::MAX {
                was.cpu_ns
            } else {
                l.cpu_ns
            };
            l.sockets = if l.sockets == u32::MAX {
                was.sockets
            } else {
                l.sockets
            };
        }
        let plain = parent == HOST && crate::cell::shares::plain_root(&spec);
        let capped = self.tree.get().cap_below(parent, spec.cpu_max);
        let capped = usize::from(capped != u32::MAX);
        let set = spec.cpus != 0;
        let ready = move |h: &mut Self, used| {
            h.ready(0, plain, move |h| Joins {
                enter: 0,
                to: h.joining(parent, 1),
                capped,
                top: id,
                plain,
                set,
                own: h.left(parent, used),
                within: false,
            })
        };
        // Into another domain (a root's is new), it first takes private
        // copies of what it shares, or stays (design D21).
        if self.tree.get().domain(parent) != Some(domain) {
            let limits = spec.limits;
            self.unshare_subtree(id, Actor::Host, |h| {
                let used = h.usage(parent);
                ready(h, used)?;
                let fits = parent != HOST || h.admits_root(id, limits);
                h.put_aside(0);
                fits.then_some(()).ok_or(TreeError::Budget)
            })?;
            // The tree sees an end and a new cell, not a move.
            self.cells_left(domain);
        }
        let used = self.usage(parent);
        let ready = ready(self, used)?;
        if parent == HOST && !self.admits_root(id, spec.limits) {
            return Err(TreeError::Budget);
        }
        // What it has from the same cell is there again.
        let has = if parent == old {
            saved.limits.memory
        } else {
            0
        };
        let was = self.narrow(parent, spec.limits.memory.saturating_sub(has))?;
        // A leaf: allocates nothing.
        if let Err(e) = self.tree_mut(|t| t.end(id, 0, &mut fresh_domain)) {
            self.widen(parent, was);
            self.put_aside(0);
            return Err(e);
        }
        let placed = if parent == HOST {
            self.tree_mut(|t| t.add_root(id, spec, skip)).map(|_| ())
        } else {
            self.tree_mut(|t| t.add_child_unlike(id, parent, spec, Actor::Host, &|_| used, skip))
        };
        // A new edge in the tree passes the exposure check (design D8).
        let placed = placed.and_then(|()| match self.handles_admit(self.tree.get(), &[id]) {
            true => Ok(()),
            false => {
                let _ = self.tree_mut(|t| t.end(id, 0, &mut fresh_domain));
                Err(TreeError::Denied)
            }
        });
        if let Err(e) = placed {
            told(e, parent);
            self.widen(parent, was);
            // Back where it was, under the number it had.
            let _ = if old == HOST {
                self.tree_mut(|t| t.add_root(id, saved, u32::from(old_pid == 2)))
                    .map(|_| ())
            } else {
                let used = self.usage(old);
                self.tree_mut(|t| t.add_child_back(id, old, saved, &|_| used, old_pid))
            };
            let more = self.sync(id);
            self.put_aside(more);
            self.sync_networks(id);
            return Err(e);
        }
        let told = [Told::Placed(id), Told::Left(old)];
        self.reshare(ready, told.into_iter());
        let mut more = self.sync(id);
        self.sync_networks(id);
        more += self.sync_up(parent);
        more += self.sync_up(old);
        self.put_aside(more);
        self.refresh_reserved();
        // A cell that never ran (placed before its first slice): its thread
        // takes its new number. One that ran, here or before a snapshot or
        // copy it came from, keeps its thread's, which its program may hold
        // (`Cell::ran`): neither its CPU time, which counts only under a
        // quota, nor the CPUs it ran on here tell.
        // A lead is number 1 of its crew instead.
        let pid = match crew {
            Some(_) => LEAD,
            None => self.tree.get().pid(id).unwrap_or(0),
        };
        self.with_live(id, |live| {
            let t = &live.cell.threads;
            if t.len() == 1 && t.current().tid == old_pid && !live.cell.ran {
                live.cell.renumber(pid);
            }
            if crew.is_some() {
                live.cell.pid = pid;
                live.rare.crew = crew;
            }
        });
        Ok(())
    }

    /// Sets cell `id`'s limits at `by`'s request (protocol version 4,
    /// `limits`): within its parent's free budget, and never below what it
    /// uses and its children reserved.
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn set_tree_limits(&mut self, id: u32, limits: Limits, by: Actor) -> Result<(), TreeError> {
        let by = self.acting(by, id)?;
        let parent = self.tree.get().get(id).ok_or(TreeError::NotFound)?.parent();
        if parent == HOST && !self.admits_root(id, limits) {
            return Err(TreeError::Budget);
        }
        let (mut own, theirs) = (self.usage(id), self.usage(parent));
        if let Some(frames) = self.counts_at_first(id) {
            own.memory = frames * FRAME_SIZE;
        }
        let usage = |c: u32| if c == id { own } else { theirs };
        let set = |t: &mut Tree| t.set_limits(id, limits, by, &usage);
        if let Err(e) = self.set_narrowed(id, limits, set) {
            self.put_aside(0);
            return Err(e);
        }
        let more = self.sync(id) + self.sync_up(parent);
        self.put_aside(more);
        self.refresh_reserved();
        Ok(())
    }

    /// The module policy of cell `id` as `ps` shows it: with the CPU time
    /// left of its budget (design D5 of `spend-module-cpu-time`).
    #[cfg_attr(
        not(any(feature = "control", feature = "ktest")),
        allow(dead_code, reason = "used by the control kernel and in-kernel tests")
    )]
    pub fn modules_shown(&self, id: u32) -> Option<Box<rhizo_control::cell::Modules>> {
        let mut m = crate::cell::asks::wire_modules(self.tree().get(id)?.modules())?;
        m.cpu_ns = self.tree().module_budget(id)?.cpu_ns;
        Some(m)
    }

    /// Gives cell `id` module policy `policy` (design D3; only the host
    /// does once the cell is made): see `rhizo_cap::Tree::set_modules`.
    /// Its own budget loses the policy's.
    #[cfg_attr(
        not(any(feature = "control", feature = "ktest")),
        allow(dead_code, reason = "used by the control kernel and in-kernel tests")
    )]
    pub fn set_modules(
        &mut self,
        id: u32,
        policy: rhizo_cap::modules::Policy,
    ) -> Result<(), TreeError> {
        let used = self.usage(id);
        let had = (self.tree().get(id)).map_or(0, |n| n.modules().budget().memory);
        let was = self.narrow(id, policy.budget().memory.saturating_sub(had))?;
        self.tree_mut(|t| t.set_modules(id, policy, rhizo_cap::Actor::Host, &|_| used))
            .inspect_err(|_| {
                self.widen(id, was);
                self.put_aside(0);
            })?;
        let more = self.sync(id);
        self.put_aside(more);
        Ok(())
    }

    /// Sets cell `id`'s egress policy and ceiling at `by`'s request
    /// (protocol version 4, `policy`): see `rhizo_cap::Tree::set_egress`.
    pub fn set_policy(
        &mut self,
        id: u32,
        egress: Egress,
        ceiling: Egress,
        by: Actor,
    ) -> Result<(), TreeError> {
        let by = self.acting(by, id)?;
        // A narrower ceiling must still hold what its cell's handles let
        // reach it (design D8): checked before it is made.
        let n = self.tree.get().get(id).ok_or(TreeError::NotFound)?;
        // Lowering the egress with the ceiling as it is needs no check
        // (design D10 of `park-idle-cells`): no edge and no ceiling
        // changes, and egresses only shrink, so whatever held holds. A
        // parent can always cut its child's network.
        let lowered = ceiling == *n.ceiling() && egress.within(n.egress());
        let tree = self.tree.get();
        let mut change = by_steps(|room| tree.plan_egress(id, egress, ceiling, by, room))?;
        if !lowered {
            self.handles_admit_change(&change)?;
        }
        let changed = self.tree.get().repoliced(&mut change);
        self.tree_mut(|t| t.make(change));
        // Enforced from now on (design D7): narrowed connections reset.
        self.sync_networks_of(&changed);
        Ok(())
    }

    /// Moves cell `id` under `to` (`HOST`: makes it a root) at `by`'s
    /// request (spec `cell-hierarchy`, re-parenting and promotion): see
    /// `rhizo_cap::Tree::reparent`. The cells whose budget, policy, domain
    /// or number changed get them.
    pub fn reparent(&mut self, id: u32, to: u32, by: Actor) -> Result<(), TreeError> {
        self.reparent_on(id, to, 0, by)
    }

    /// [`reparent`](Self::reparent), and made a root, the cell gets the
    /// exclusive CPU set `cpus` (design D17; 0: none), which only the host
    /// gives (control protocol version 5).
    pub fn reparent_on(&mut self, id: u32, to: u32, cpus: u64, by: Actor) -> Result<(), TreeError> {
        // The host's move can take an identifier for a new domain, again and
        // again: refused where making a cell is.
        if by == Actor::Host && !ids_below(CELL_IDS) {
            return Err(TreeError::NoMemory);
        }
        let n = self.tree.get().get(id).ok_or(TreeError::NotFound)?;
        if cpus != 0
            && (to != HOST
                || by != Actor::Host
                || !crate::cell::shares::set_fits(self.tree.get(), id, cpus))
        {
            return Err(TreeError::Invalid);
        }
        let (old, limits) = (n.parent(), n.limits());
        // The holder of a control handle moves the cell as its parent
        // would, and only under a parent it controls too (design D2).
        let asked = by;
        let by = self.acting(asked, id)?;
        if by != asked && to != HOST && !self.controls(asked, to) {
            return Err(TreeError::Denied);
        }
        // The move is checked whole first, the exposure check of the
        // handles included (design D8: a promoted cell's former ancestors
        // no longer count as its trusted base), so a refused move takes no
        // private copies. What may not happen is refused whatever memory
        // the kernel has free. Planned, not made on a copy of the tree
        // (design D9 of `park-idle-cells`): the tree keeps its contents
        // until the move is made.
        let used = self.usage(to);
        let mut counts = self.counts(id)?;
        let usage = |c| match counts.binary_search_by_key(&c, |c| c.id) {
            _ if c == to => used,
            Ok(at) => Limits {
                cpu_ns: counts[at].ns,
                ..Limits::ZERO
            },
            Err(_) => Limits::ZERO,
        };
        let now = crate::cell::budgets::clock();
        let plan = |h: &mut Self| {
            by_steps(|room| {
                h.tree_room(|t| t.plan_reparent(id, to, by, &usage, now, &mut fresh_domain, room))
            })
        };
        // A cell's move to a root is refused as its children are.
        let planned = match asked {
            Actor::Cell(cell) if to == HOST => self.taking_id(cell, plan)?,
            _ => plan(self),
        };
        // A cell's promotion refused by a limit names it (design D7 of
        // `bound-promotion`).
        if to == HOST && by != Actor::Host {
            let tree = self.tree.get();
            let limit = match planned {
                Err(TreeError::Denied) if !tree.in_module(id) => tree.cpu_holder(old).map(|h| {
                    alloc::format!("cell {h} above has a CPU cap or an exclusive CPU set")
                }),
                Err(TreeError::Budget) => Some("no part left of a CPU weight".into()),
                _ => None,
            };
            if let Some(limit) = limit {
                let detail = alloc::format!("promotion refused: {limit}");
                crate::audit::caused(Kind::Tree, id, 0, detail.as_bytes());
            }
        }
        let mut change = planned.inspect_err(|e| told(*e, to))?;
        if cpus != 0 {
            let tree = self.tree.get();
            by_steps(|room| tree.plan_cpus(&mut change, cpus, room))?;
        }
        self.handles_admit_change(&change)?;
        let left = match to {
            HOST => self.limits_above(old),
            _ => String::new(),
        };
        // The host's promotion keeps the parent's limits: the new root's
        // whole reservation is new to the kernel (a parent's moves it).
        if to == HOST && by == Actor::Host && old != HOST && !self.admits(limits.reservation()) {
            return Err(TreeError::Budget);
        }
        let leaves = match to {
            HOST => old != HOST,
            _ => self.tree.get().domain(to) != self.tree.get().domain(id),
        };
        // The memory of the cell that asks; for the host, of the one moved.
        let whose = match by {
            Actor::Cell(cell) => cell,
            Actor::Host => id,
        };
        // A cell without children promoted with its weight whole.
        let plain = to == HOST
            && cpus == 0
            && !change.splits_weight()
            && crate::cell::shares::plain_as_root(self.tree.get(), id);
        let root = self.tree.get().root_of(id).unwrap_or(HOST);
        // Leaving its domain, its subtree first takes private copies of
        // what it shares there, or the move is refused (design D21).
        let room = self.handles_room_to_move();
        let ready = move |h: &mut Self| {
            h.ready(0, plain, move |h| {
                let holds = h.usage(whose);
                let tree = h.tree.get();
                let moved = tree.subtree(id).map_or(0, |s| s.len());
                // They get the cap there, if there is one.
                let there = tree.get(to).map(|n| tree.standing(n).cpu_max);
                let capped = there.is_some_and(|cap| cap != u32::MAX);
                Joins {
                    enter: 0,
                    to: h.joining(to, moved),
                    capped: if capped { moved } else { 0 },
                    top: id,
                    plain,
                    set: cpus != 0,
                    own: h.left(whose, holds),
                    within: by != Actor::Host && h.is_limited(whose),
                }
            })
        };
        let copied = match leaves {
            true => room.and_then(|()| self.unshare_subtree(id, asked, |h| ready(h).map(drop))),
            false => room,
        };
        let ready = match copied.and_then(|()| ready(self)) {
            Ok(ready) => ready,
            Err(e) => {
                self.put_aside(0);
                return Err(e);
            }
        };
        // Out of the limit of the cell above from here on, or nothing moves.
        if to != old
            && let Err(e) = self.narrow(to, limits.memory)
        {
            self.put_aside(0);
            return Err(e);
        }
        // What changed is listed already: nothing to allocate for it.
        let changed = self.tree.get().repoliced(&mut change);
        let sub = self.tree_mut(|t| t.make(change));
        if !sub.is_empty() {
            // Before the quotas, which fall by as much: a cell that runs
            // meanwhile is never over its own.
            self.each_count(&mut counts, |counted, paid| {
                *counted = counted.saturating_sub(*paid);
            });
        }
        let told = [Told::Placed(id), Told::Left(old), Told::Weighs(root)];
        self.reshare(ready, told.into_iter());
        self.handles_moved(id);
        self.pause_if_stopped(id);
        self.adds_moved(id);
        if by == Actor::Host && !left.is_empty() {
            let detail = alloc::format!("by the host, leaving {left} of the cells above");
            crate::audit::record(Kind::Moved, id, 0, detail.as_bytes());
        }
        let mut more = 0;
        for &cell in &sub {
            more += self.sync(cell);
        }
        self.sync_networks_of(&changed);
        more += self.sync_up(old);
        more += self.sync_up(to);
        self.put_aside(more);
        self.refresh_reserved();
        Ok(())
    }

    /// The cells of `id`'s subtree that used CPU time, in order, with how
    /// much (design D7 of `spend-module-cpu-time`).
    pub(super) fn counts(&mut self, id: u32) -> Result<Vec<Count>, TreeError> {
        let sub = self.tree.get().subtree(id)?;
        let mut counts = Vec::new();
        (counts.try_reserve_exact(sub.len())).map_err(|_| TreeError::NoMemory)?;
        counts.extend(sub.iter().map(|&id| Count {
            id,
            ns: 0,
            found: false,
        }));
        counts.sort_unstable_by_key(|c| c.id);
        self.each_count(&mut counts, |counted, ns| *ns = *counted);
        counts.retain(|c| c.ns != 0);
        Ok(counts)
    }

    /// Calls `f` with the CPU time counted for each cell of `cells`, wherever
    /// its count is until its end is applied to the tree, and with its `ns`.
    /// One pass over those suspended, the templates and the ends, however
    /// many `cells` are.
    pub(super) fn each_count(&mut self, cells: &mut [Count], f: impl Fn(&mut u64, &mut u64)) {
        cells.iter_mut().for_each(|c| c.found = false);
        let visit = |cells: &mut [Count], id: u32, counted: &mut u64| {
            if let Ok(at) = cells.binary_search_by_key(&id, |c| c.id) {
                f(counted, &mut cells[at].ns);
                cells[at].found = true;
            }
        };
        for s in &mut self.suspended {
            visit(cells, s.id, &mut s.cpu_ns);
        }
        for (cell, ..) in &mut self.templates {
            visit(cells, cell.id, &mut cell.cpu_ns);
        }
        for c in cells.iter_mut().filter(|c| !c.found) {
            let live = self.with_live(c.id, |live| f(&mut live.cell.cpu_ns, &mut c.ns));
            c.found = live.is_some();
        }
        if cells.iter().all(|c| c.found) {
            return;
        }
        self.gather(); // the rest ended, maybe on another CPU
        for e in &mut self.ends {
            if let Ok(at) = cells.binary_search_by_key(&e.id, |c| c.id)
                && !cells[at].found
            {
                f(&mut e.cpu_ns, &mut cells[at].ns);
            }
        }
    }

    /// The limits of `at` and its ancestors that a cell below them no
    /// longer has once the host makes it a root (design D7 of
    /// `bound-promotion`), for its audit record.
    pub(super) fn limits_above(&self, mut at: u32) -> String {
        let tree = self.tree.get();
        let mut has = [false; 3];
        while let Some(n) = tree.get(at) {
            has[0] |= tree.deadline(at, 0).is_some();
            has[1] |= tree.standing(n).cpu_max != u32::MAX;
            has[2] |= n.cpus() != 0;
            at = n.parent();
        }
        let names = ["the deadline", "the CPU cap", "the exclusive CPU set"];
        let named = names.iter().zip(has).filter(|(_, h)| *h);
        named.map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
    }

    /// Ends cell `id` and its whole subtree at `by`'s request, whatever
    /// their policy for when a parent ends (spec `control-plane`, subtree
    /// kill): live cells are killed, templates dropped and suspended ones
    /// reported killed in [`finished`](Self::finished).
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn kill_tree(&mut self, id: u32, by: Actor) -> Result<(), TreeError> {
        if !self.controls(by, id) {
            return Err(self.refusal(id));
        }
        let sub = self.tree.get().subtree(id)?;
        for &cell in sub.iter().rev() {
            self.end_node(cell);
        }
        Ok(())
    }

    /// Suspends every live cell of `id`'s subtree at `by`'s request (spec
    /// `cell-hierarchy`: ownership is not scheduling, so only on request);
    /// returns each suspended cell's identifier and snapshot. A cell that
    /// [`suspend`](Host::suspend) refuses keeps running: one whose snapshot
    /// does not fit, or one holding a handle's `O_PATH` descriptor.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn suspend_tree(&mut self, id: u32, by: Actor) -> Result<Vec<(u32, Snapshot)>, TreeError> {
        if !self.controls(by, id) {
            return Err(self.refusal(id));
        }
        let sub = self.tree.get().subtree(id)?;
        let mut out = Vec::new();
        for cell in sub {
            if let Some(snapshot) = self.suspend(cell) {
                out.push((cell, snapshot));
            }
        }
        Ok(out)
    }

    /// Why `by` was refused an operation on cell `id`.
    pub(in crate::cell) fn refusal(&self, id: u32) -> TreeError {
        match self.tree.get().get(id) {
            Some(_) => TreeError::Denied,
            None => TreeError::NotFound,
        }
    }

    /// Ends cell `id` alone, wherever it is (its children are ended first
    /// by [`kill_tree`](Self::kill_tree)).
    pub(in crate::cell) fn end_node(&mut self, id: u32) {
        if let Some(at) = self.suspended.iter().position(|s| s.id == id) {
            self.end_suspended(at);
            self.finished.push(Finished {
                id,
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
            self.settle();
        } else if !self.drop_template(id) {
            self.kill(id);
        }
    }
}
