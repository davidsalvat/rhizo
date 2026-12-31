//! Forks and templates: many cells from one.

use super::*;

impl Host {
    /// Puts `live`, which never runs again, among the templates (design D3
    /// of `count-inherited-memory`). A root's pages are the host's and its
    /// limit nobody's, unless a fork of it still counts them; without a
    /// limit they become so with its first copy that has one
    /// ([`give_pages`](Self::give_pages)). Any other cell with a limit stays
    /// a member of its family, with its limit set aside: its parent gets it
    /// back once the template goes, when copies may still hold its pages.
    pub(super) fn keep_template(&mut self, live: Live) {
        let Live {
            cell,
            fs,
            demand,
            mut frames,
            ..
        } = live;
        let mut fs = fs.into_sole();
        fs.inherit();
        let root = self.is_root(cell.id);
        let mut keeps = frames.is_family() || frames.is_limited();
        if keeps {
            let pt = PageTable::<Format>::from_root(cell.root);
            keeps = !(root && sharing(true, || frames.freeze(&pt, &DirectMap, &mut KernelFrames)));
            if !keeps {
                // It keeps them, no longer counted. What a copy gives up
                // meanwhile may be taken twice, as far as the pot has it.
                let blocks = if frames.shares_files() {
                    fs.blocks_shared()
                } else {
                    0
                };
                memory::RESERVE.shift(frames.leave_files(blocks), 0);
            }
            if keeps && !frames.is_family() {
                frames.start_family(&count_held(cell.root, None, true));
            }
        }
        if keeps {
            if root {
                let none = Quota::NONE.frames();
                memory::RESERVE.add(frames.move_limit(none) + frames.move_budget(0, 0));
            }
            self.held_aside.push((cell.id, frames));
        }
        self.unmarked.push((cell.id, 0));
        self.templates.push((cell, fs, demand.wx));
    }

    /// Marks the zero pages of one 2 MiB of the template first in line, so
    /// that a copy giving them up reads none (design D2 of
    /// `mark-zero-pages`). For the boot CPU while no cell waits for one: no
    /// lock is held, and copies may be made, written and ended on other CPUs
    /// meanwhile ([`PageTable::mark_zeros`]).
    pub(in crate::cell) fn mark_zeros(&mut self) {
        let Some(&(id, from)) = self.unmarked.first() else {
            return;
        };
        let next = (self.templates.iter())
            .find(|(c, ..)| c.id == id)
            .and_then(|(c, ..)| {
                PageTable::<Format>::from_root(c.root).mark_zeros(&mut DirectMap, from)
            });
        match next {
            Some(at) => self.unmarked[0].1 = at,
            None => drop(self.unmarked.remove(0)), // done
        }
    }

    /// Whether every template has its zero pages marked.
    #[cfg(any(feature = "ktest", feature = "bench-cell"))]
    pub fn zeros_marked(&self) -> bool {
        self.unmarked.is_empty()
    }

    /// Makes the pages of template `id`, whose tables are at `root`, the
    /// host's before it gets a copy with a memory limit, which would count
    /// none of what it copies or gives back of them otherwise (design D3 of
    /// `count-inherited-memory`). Once: the root, which is the template's
    /// alone, has the mark after that. Other copies may run meanwhile, for
    /// nothing they map changes.
    pub(in crate::cell) fn give_pages(&self, id: u32, root: u64) {
        if !is_kept(root) && self.aside_family(id).is_none() {
            let pt = PageTable::<Format>::from_root(root);
            let meter = Meter::new(0, u64::MAX);
            sharing(true, || meter.freeze(&pt, &DirectMap, &mut KernelFrames));
        }
    }

    /// Forks live cell `id` into `n` children that share its memory
    /// copy-on-write (spec `fork`); returns their identifiers. A child has
    /// the cell's state, a new identifier and tag, and its own output.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn fork(&mut self, id: u32, n: usize) -> Option<Vec<u32>> {
        let _p = cost::scope(Part::Spawn);
        let Copies {
            lives: mut children,
            ends,
            wake,
            limited,
            aside,
        } = self.copies(id, n, None)?;
        if !self.enter_copies(id, &mut children) {
            // All or nothing: the children made so far never ran.
            self.put_aside(0);
            for child in &children {
                Self::discard(child);
            }
            return None;
        }
        if limited && !self.copies_entered(id, &mut children) {
            return None;
        }
        if !limited && self.admitted != 0 {
            self.put_aside(0); // copies of a member without a limit
        }
        if any_handles() {
            self.copy_handles(id, &ends, &mut children);
        }
        drop(aside);
        let ids: Vec<u32> = children.iter().map(|c| c.cell.id).collect();
        // Copies have their source's egress policy (design D7).
        self.enter_networks(&ids);
        for child in children {
            // Asleep as the cell was, unless a call of its ended meanwhile.
            let wake = wake.filter(|_| !child.cell.threads.is_runnable());
            self.requeue(child, wake);
        }
        Some(ids)
    }

    /// `n` copies of live cell `id`, sharing its memory copy-on-write, in
    /// no tree and not yet run ([`Copies`]); the cell goes back to the
    /// scheduler. All or none: `None` if the frames run short
    /// or, for siblings (copies placed beside it), the kernel cannot
    /// take them. Its own copy, with a limit of `own` bytes, is refused if
    /// it starts with more counted (design D4 of `count-inherited-memory`).
    /// What copies of a cell with a memory limit inherit is set aside with
    /// their limits, at the next [`put_aside`](Self::put_aside).
    #[inline(always)]
    pub(in crate::cell) fn copies(
        &mut self,
        id: u32,
        n: usize,
        own: Option<u64>,
    ) -> Option<Copies> {
        let siblings = own.is_none();
        let (mut parent, wake) = self.take_cell(id)?;
        // Not of a crew: what it took counts for nobody else (design D5 of
        // `add-cell-processes`).
        if parent.frames.account().is_some() || parent.fs.one().is_none() {
            self.requeue(parent, wake);
            return None;
        }
        let memory = parent.cell.quota.memory;
        let limited = memory != u64::MAX;
        if limited && !siblings && !count_tables(&mut parent) {
            self.requeue(parent, wake);
            return None;
        }
        if limited || parent.frames.is_family() {
            if siblings && !self.admits_copies(id, n, over(&parent.frames, memory)) {
                self.requeue(parent, wake);
                return None;
            }
            // The copies get their limits once they are in the tree: set
            // aside by now (a root's), or out of its parent's (a cell's own
            // copy: out of its own).
            parent.cell.quota.memory = u64::MAX;
        }
        let pt = PageTable::<Format>::from_root(parent.cell.root);
        // Pages still pending from a lazy resume come back first; short of
        // frames, no copy is made and the cell keeps the rest pending.
        if let Some(lazy) = parent.demand.lazy.as_mut()
            && !lazy.finish(&pt, &parent.frames)
        {
            self.put_aside(0);
            parent.cell.quota.memory = memory;
            self.requeue(parent, wake);
            return None;
        }
        parent.demand.lazy = None;
        sync_fp(&mut parent, false);
        let ends: Vec<u32> = match any_handles() {
            true => parent.fs.sole().sockets().collect(),
            false => Vec::new(),
        };
        // Design D3 of `bound-file-copies`.
        let handles = any_handles() && self.holds_handles(id);
        let aside = hold_for_copies(parent.fs.sole(), handles, n, limited && !siblings);
        let mut children = Vec::with_capacity(n);
        for _ in 0..n {
            if aside.is_none() || !may_copy(&parent.cell) {
                break;
            }
            let meter = match limited || parent.frames.is_family() {
                true => match self.fork_meter(&mut parent, own) {
                    None => break,
                    meter => meter,
                },
                false => None,
            };
            let Some(mut child) = self.child_of(
                parent.cell.clone(),
                parent.fs.sole().clone(),
                parent.demand.wx.clone(),
                (parent.output.is_some(), parent.echo),
                (siblings && !limited, limited),
                meter,
            ) else {
                break;
            };
            // Its calls that wait on descriptors, made again, end when the
            // source's do (change `keep-fork-deadlines`).
            if !parent.deadlines.is_empty() {
                child.deadlines.clone_from(&parent.deadlines);
            }
            if parent.fs.sole().locks_volumes() {
                // A lock its threads wait for wakes the source only: each
                // asks for itself.
                child.cell.threads.wake_io();
            }
            children.push(child);
        }
        if siblings {
            // The host's fork: a cell must not clear its count by asking
            // for a copy of itself, even one that is refused.
            parent.frames.set_copied(0);
        }
        parent.cell.quota.memory = memory;
        // The parent lost write access to everything it shares: drop what its
        // TLB still caches (on other CPUs, when it next runs there).
        user::flush_user(parent.cell.root, parent.tag);
        parent.clean = flushed_by_kernel_on(crate::arch::cpu::index());
        #[cfg(feature = "ktest")]
        held_by(crate::arch::cpu::index(), parent.tag, parent.cell.id);
        parent.shares = true;
        self.requeue(parent, wake);
        if children.len() < n {
            self.put_aside(0);
            for child in &children {
                Self::discard(child);
            }
            return None;
        }
        Some(Copies {
            lives: children,
            ends,
            wake,
            limited,
            aside: aside?,
        })
    }

    /// A new live cell sharing `cell`'s memory copy-on-write, with its
    /// files `fs` and its write-or-execute ranges `wx`. Only counts go up,
    /// on tables `cell` holds, and only `cell`'s root changes: no
    /// [`SHARING`], even while cells sharing those tables run (design D3 of
    /// `host-ops-per-cell`). It stays in `cell`'s domain (design D13 of
    /// `add-cell-hierarchy`), so sharing tells it nothing it does not hold.
    /// It is a copy (design D22 of
    /// `add-cell-hierarchy`): its generation is one more, and its wipe
    /// ranges read as zero, the only work done for cells that have some;
    /// without `wipe`, once the caller has its limit in the tree
    /// ([`wipe_copy`]). `meter` counts what it inherits, but its root, if
    /// `cell` is of a family of forks.
    pub(in crate::cell) fn child_of(
        &mut self,
        mut cell: Cell,
        mut fs: Fs,
        wx: WxRanges,
        (capture, echo): (bool, bool),
        (wipe, limited): (bool, bool),
        meter: Option<Meter>,
    ) -> Option<Box<Live>> {
        let id = new_id()?;
        if meter.as_ref().is_some_and(Meter::shares_files) {
            fs.count_as_source();
        }
        let pt = PageTable::<Format>::from_root(cell.root);
        // A copy for a cell with a memory limit takes its root out of what is
        // set aside: a queue that filled is no reason to refuse it.
        let child = match limited {
            false => pt.fork_lower_half(&mut DirectMap, &mut KernelFrames),
            true => {
                let root = Meter::new(0, 1);
                pt.fork_lower_half(&mut DirectMap, &mut cell_frames(&root))
            }
        };
        let child = child.ok()?;
        // The child has the cell's quotas and none of its usage (design D3
        // of `add-cell-quotas`): what it shares stays counted to the cell.
        // Changed in place: a new one would copy the cell's record once more.
        (cell.id, cell.root, cell.cpu_ns) = (id, child.root(), 0);
        cell.generation += 1;
        let fs = fork_cell_files(fs, &mut cell);
        let mut live = self.new_live(cell, capture, echo, fs, 1); // its root
        if live.cell.signals.is_some() {
            signals::copied(&mut live);
        }
        live.shares = true;
        if let Some(meter) = meter {
            meter.set_used(meter.used() + 1);
            live.frames = meter;
        }
        // One check for a cell without ranges, as most: `live` has none yet.
        if !wx.is_empty() {
            live.demand.wx = wx;
            if wipe && !wipe_copy(&live) {
                Self::discard(&live);
                return None;
            }
        }
        Some(live)
    }

    /// Freezes live cell `id` into a template: it never runs again, and
    /// [`spawn_from_template`](Self::spawn_from_template) forks it.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell", feature = "control")),
        allow(
            dead_code,
            reason = "used by in-kernel tests, benchmarks and the control kernel"
        )
    )]
    pub fn freeze(&mut self, id: u32) -> bool {
        let _p = cost::scope(Part::Spawn);
        let Some((mut live, wake)) = self.take_cell(id) else {
            return false;
        };
        let pt = PageTable::<Format>::from_root(live.cell.root);
        let undone =
            live.frames.account().is_none() && live.fs.one().is_some() && undo_cut(&mut live);
        let lazy = live.demand.lazy.as_mut();
        if !undone || lazy.is_some_and(|l| !l.finish(&pt, &live.frames)) {
            self.requeue(live, wake);
            return false;
        }
        // A template never lets a lock go, and none wakes its copies. What
        // they counted goes with its meter, below.
        if live.fs.sole().locks_volumes() {
            live.fs.sole_mut().lose_locks(None);
            live.cell.threads.wake_io();
        }
        sync_fp(&mut live, true);
        user::release_user(live.cell.root, live.tag);
        free_tag(live.tag);
        self.keep_template(*live);
        self.pause_deadline(id);
        true
    }

    /// A snapshot of template `id` (design D3 of `snapshots-on-disk`): it
    /// refers to the template's pages it shares, which stay the
    /// template's. Its sockets are recorded, none parked. `None` when the
    /// kernel heap could not hold it and its export.
    #[cfg_attr(
        not(any(feature = "control", feature = "ktest")),
        allow(dead_code, reason = "used by the control kernel and in-kernel tests")
    )]
    pub fn template_snapshot(&mut self, id: u32) -> Option<Snapshot> {
        let _p = cost::scope(Part::Spawn);
        // Its cell handles, for a host binding their labels at a load;
        // its endpoints read as reset in what it restores.
        let handles = match any_handles() {
            true => {
                let fs = self.templates.iter().find(|(c, ..)| c.id == id)?.1.clone();
                self.handles_of(id, &fs)
            }
            false => rhizo_snapshot::Handles::default(),
        };
        let (cell, fs, wx) = self.templates.iter_mut().find(|(c, ..)| c.id == id)?;
        // What it is loaded into is a copy, as its forks are.
        if let Some(s) = cell.signals.as_deref_mut() {
            s.keep_for_copy();
        }
        let (mut bytes, mut pages) = (0, 0);
        PageTable::<Format>::from_root(cell.root).for_each_lower_leaf(
            &DirectMap,
            &mut |_, _, size, _| {
                bytes += size.bytes();
                pages += 1;
            },
        );
        // The snapshot and its export each hold its pages and its files.
        let _aside = hold(2 * (bytes + fs.encoded_len() as u64))?;
        let family = (self.held_aside.iter())
            .find(|h| h.0 == id && h.1.is_family())
            .map(|h| &h.1);
        if let Some(meter) = family
            && !own_tables(cell.root, meter)
        {
            return None;
        }
        let (files, sockets) = export_sockets(fs, id);
        let mut snapshot = sharing(true, || {
            Snapshot::capture::<Format>(
                user::MACHINE,
                cell,
                &[],
                wx,
                &files,
                &sockets,
                &handles,
                now_ns(),
                &mut DirectMap,
                &mut KernelFrames,
                release_frame,
                false,
                pages,
            )
        });
        if let Some(meter) = family {
            let counts = meter.refer(snapshot.counts(is_kept));
            counts.into_iter().for_each(|m| snapshot.count_by(m));
        }
        let profile = cell.cpu;
        self.record_tree(&mut snapshot, id);
        cpu::record(&mut snapshot, profile);
        close_parked(&snapshot);
        Some(snapshot)
    }

    /// Whether template `id` may be published, its copies then going into
    /// other domains (design D22 of `add-cell-hierarchy`): not if the cell
    /// it was made of reached the network card, unless the host attests
    /// (`attested`) that it holds no secret. `None` if there is no such
    /// template ([`publish`](Self::publish) asks it). A refusal, and a
    /// publication on the host's word, are audited (design D18).
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn may_publish(&self, id: u32, attested: bool) -> Option<bool> {
        let (cell, ..) = self.templates.iter().find(|(c, ..)| c.id == id)?;
        if cell.exposed {
            let domain = self.tree.get().root_of(id).unwrap_or(0);
            if attested {
                crate::audit::record(
                    crate::audit::Kind::Attested,
                    id,
                    domain,
                    b"published on the host's word that it holds no secret: it reached the \
                      network card",
                );
            } else {
                crate::audit::caused(
                    crate::audit::Kind::Publish,
                    id,
                    domain,
                    b"it reached the network card: publishing it needs the host's attestation",
                );
            }
        }
        Some(attested || !cell.exposed)
    }

    /// Drops template `id`: its memory and sockets go back once no copy
    /// shares them. Returns whether it existed.
    pub fn drop_template(&mut self, id: u32) -> bool {
        let Some((cpu_ns, aside)) = self.remove_template(id) else {
            return false;
        };
        self.ends.push(End {
            id,
            freed: 0,
            cpu_ns,
            aside,
        });
        self.settle();
        true
    }

    /// Drops template `id` without applying it to the tree; returns the CPU
    /// time it used before it was one and the frames still set aside for it,
    /// `None` if it did not exist.
    pub(in crate::cell) fn remove_template(&mut self, id: u32) -> Option<(u64, u64)> {
        let index = self.templates.iter().position(|(c, ..)| c.id == id)?;
        let (template, fs, _) = self.templates.swap_remove(index);
        self.unmarked.retain(|&(unmarked, _)| unmarked != id);
        self.forget_modules(template.id);
        let mut meter = self.take_aside(template.id);
        let stay = self.end_template_memory(template.id, template.root, meter.as_ref());
        release_sockets(&fs, template.id, true);
        // What it has open on volumes goes while they are attached.
        let files = match stay {
            true => {
                let (files, shared) = fs.leave_shared();
                self.published.files.push(files);
                (meter.as_mut()).map_or(0, |m| m.leave_files(shared))
            }
            false => (meter.as_mut()).map_or(0, |m| sched::leave_files(m, fs)),
        };
        self.cell_left(template.id, Ending::Killed);
        let aside = meter.map_or(0, |m| m.end());
        memory::RESERVE.shift(files, 0);
        Some((template.cpu_ns, aside))
    }

    /// Starts a new cell from template `id`: a fork of the frozen cell, with
    /// every deadline of its threads expired (spec `fork`, templates keep no
    /// time).
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell", feature = "control")),
        allow(
            dead_code,
            reason = "used by in-kernel tests, benchmarks and the control kernel"
        )
    )]
    pub fn spawn_from_template(&mut self, id: u32, capture: bool, echo: bool) -> Option<u32> {
        let _p = cost::scope(Part::Spawn);
        let index = self.templates.iter().position(|(c, ..)| c.id == id)?;
        let (cell, fs, _) = &self.templates[index];
        if !may_copy(cell) {
            return None;
        }
        // One check for most copies. It names all that a copy may hold and
        // memory is asked for: a memory limit, handles and sockets.
        let plain = cell.quota.memory == u64::MAX && self.aside_family(id).is_none();
        match plain && !any_handles() && !fs.has_sockets() {
            true => self.copy_template(id, index, false, (capture, echo)),
            false => self.copy_held(id, index, (capture, echo)),
        }
    }

    /// [`copy_template`](Self::copy_template) for the other copies, with
    /// the memory for what the kernel changes in them held until it has
    /// (design D3 of `bound-file-copies`).
    #[inline(never)]
    pub(super) fn copy_held(&mut self, id: u32, index: usize, out: (bool, bool)) -> Option<u32> {
        let memory = self.templates[index].0.quota.memory;
        let limited = memory != u64::MAX;
        let over = self.aside_family(id).map_or(0, |m| over(m, memory));
        if (limited || over != 0) && !self.admits_copies(id, 1, over) {
            return None;
        }
        let handles = any_handles() && self.holds_handles(id);
        if limited {
            self.give_pages(id, self.templates[index].0.root);
        }
        let aside = hold_for_copies(&self.templates[index].1, handles, 1, false);
        let copy = (aside.is_some())
            .then(|| self.copy_template(id, index, true, out))
            .flatten();
        self.put_aside(0); // if no copy took it
        copy
    }

    /// A new cell from template `id`, at `index`: not `held` for a plain
    /// copy, which has no memory limit and in which the kernel changes
    /// nothing. Inlined, so that plain copies carry nothing of the others.
    #[inline(always)]
    pub(super) fn copy_template(
        &mut self,
        id: u32,
        index: usize,
        held: bool,
        out: (bool, bool),
    ) -> Option<u32> {
        let (cell, fs, wx) = &self.templates[index];
        let (mut cell, fs, wx) = (cell.clone(), fs.clone(), wx.clone());
        let limited = held && cell.quota.memory != u64::MAX;
        let handles = held && any_handles();
        let ends: Vec<u32> = match handles {
            true => fs.sockets().collect(),
            false => Vec::new(),
        };
        if limited {
            cell.quota.memory = u64::MAX; // until it is in the tree
        }
        let meter = match held {
            true => self.fork_aside(id),
            false => None,
        };
        let mut child = self.child_of(cell, fs, wx, out, (!limited, limited), meter)?;
        child.expire_timers();
        let mut copies = [child];
        if !self.enter_copies(id, &mut copies) {
            Self::discard(&copies[0]);
            return None;
        }
        if limited && !self.copies_entered(id, &mut copies) {
            return None;
        }
        if handles {
            self.copy_handles(id, &ends, &mut copies);
        }
        let [child] = copies;
        let child_id = child.cell.id;
        self.resume_deadline(child_id);
        self.enter_networks(&[child_id]);
        self.admit(|s| file(s, None, child));
        Some(child_id)
    }
}

impl Host {
    /// The meter of template `id`, if it stays a member of a family.
    pub(in crate::cell) fn aside_family(&self, id: u32) -> Option<&Meter> {
        let of = self.held_aside.iter().find(|h| h.0 == id);
        of.map(|h| &h.1).filter(|m| m.is_family())
    }

    /// The meter of a copy of template `id`, if that is of a family.
    pub(in crate::cell) fn fork_aside(&mut self, id: u32) -> Option<Meter> {
        let blocks = (self.templates.iter())
            .find(|(c, ..)| c.id == id)?
            .1
            .blocks();
        let mut of = self.held_aside.iter_mut();
        let of = of.find(|h| h.0 == id && h.1.is_family())?;
        let (mut meter, more) = of.1.fork()?;
        self.admitted -= more + of.1.fork_files(&mut meter, blocks);
        Some(meter)
    }

    /// The meter of a copy of `live`, whose first copy makes it the first of
    /// a family (design D2 of `count-inherited-memory`). `None` if the
    /// copy's limit of `own` bytes is less than it starts with.
    #[cold]
    #[inline(never)]
    fn fork_meter(&mut self, live: &mut Live, own: Option<u64>) -> Option<Meter> {
        if !live.frames.is_family() {
            let own = count_held(live.cell.root, None, live.shares);
            live.frames.start_family(&own);
        }
        if own.is_some_and(|limit| live.frames.used() * FRAME_SIZE > limit) {
            return None;
        }
        // In what is set aside by now for its limit, or in its source's.
        let (mut meter, more) = live.frames.fork()?;
        self.admitted -= more + live.frames.fork_files(&mut meter, live.fs.sole().blocks());
        Some(meter)
    }
}

/// The frames that a copy of the cell of `meter` with a limit of `limit`
/// bytes needs besides that: what it starts with past its limit, or all of
/// it without one.
fn over(meter: &Meter, limit: u64) -> u64 {
    match (meter.is_family(), limit) {
        (false, _) => 0,
        (true, u64::MAX) => meter.used(),
        (true, limit) => meter.used().saturating_sub(limit / FRAME_SIZE),
    }
}

/// Makes the tables at `root` their cell's own, as a capture needs them, by
/// its `meter`, of a family of forks. Its limit does not refuse them: they go
/// back at once.
pub(super) fn own_tables(root: u64, meter: &Meter) -> bool {
    let pt = PageTable::<Format>::from_root(root);
    let own = || pt.unshare_tables(&mut DirectMap, &mut cell_frames(meter));
    sharing(true, || meter.restoring(0, own)).is_ok()
}

/// Copies of a live cell, made by [`Host::copies`].
pub(in crate::cell) struct Copies {
    /// The copies, in no tree and not yet run.
    #[allow(clippy::vec_box, reason = "the scheduler takes each one boxed")]
    pub lives: Vec<Box<Live>>,
    /// The sockets the cell's files hold.
    pub ends: Vec<u32>,
    /// When the cell next wakes, if it sleeps.
    pub wake: Option<u64>,
    /// Whether the cell has a memory limit.
    pub limited: bool,
    /// Memory for what the kernel changes in the copies before they run.
    pub aside: Aside,
}

impl Host {
    /// Makes `snapshot`, taken in another domain than the one `cell`,
    /// restored from it, just entered, one of `cell`'s domain (design D21
    /// of `add-cell-hierarchy`): it keeps referring only to public frames.
    /// `false`, with `cell` taken out of the tree again, if memory cannot
    /// hold the contents of the others beside the snapshot, which is written
    /// anew, and the `room` its restore holds already.
    #[cold]
    #[inline(never)]
    pub(super) fn moved(&mut self, snapshot: &mut Snapshot, cell: &Cell, room: u64) -> bool {
        let Some(mut public) = self.public_frames(Needs::Open) else {
            self.leave_restored(cell, snapshot.origin());
            return false;
        };
        // Frames it alone holds are no domain's but its own (design D6 of
        // `incremental-suspend`): kept, not copied.
        // One a save reads as well is shared with no cell for that.
        let others = u32::from(self.lent.is_some());
        let mut keep = |phys, size| !frames::has_more(phys, size, others) || public(phys);
        let copied: u64 = (0..snapshot.pages())
            .map(|i| snapshot.page(i))
            .filter(|p| matches!(p.data, Data::Frame(phys) if !keep(phys, p.size)))
            .map(|p| p.size.bytes())
            .sum();
        // Set aside for it: by its limit, or as it was admitted just now.
        let admitted = u64::try_from(self.admitted).unwrap_or(0);
        let held = self.aside(snapshot.origin()) + self.aside(cell.id);
        let aside = ((held + admitted) * FRAME_SIZE).saturating_sub(room);
        // Its pages come out of that; the rest of the snapshot, written anew,
        // is asked for beside it.
        let own = copied.min(aside);
        let bytes = copied - own + snapshot.heap_bytes() as u64;
        let done = copied == 0
            || memory::beside(|| {
                let held = hold_beside(bytes, own, 0);
                if held.is_some() {
                    snapshot.move_to(cell.domain, &DirectMap, &mut keep);
                }
                held.is_some()
            });
        if !done {
            self.leave_restored(cell, snapshot.origin());
        }
        done
    }
}

/// Makes the wipe ranges of `live`, a copy that never ran, read as zero
/// (design D22 of `add-cell-hierarchy`), within its memory limit; returns
/// whether it could. Kept out of line: copies of cells without ranges never
/// come here.
#[cold]
#[inline(never)]
pub(in crate::cell) fn wipe_copy(live: &Live) -> bool {
    if live.demand.wx.wiped().is_empty() {
        return true;
    }
    let pt = PageTable::<Format>::from_root(live.cell.root);
    let mut frames = cell_frames(&live.frames);
    let ranges = live.demand.wx.wiped();
    sharing(true, || {
        space::wipe(&pt, &mut DirectMap, &mut NewSpace, &mut frames, ranges)
    })
    .is_ok()
}

/// Whether `cell` may be copied: its thread table, which a cell of
/// thousands of threads makes megabytes long, fits. Otherwise the copy
/// fails as it does for lack of frames, instead of an allocation the
/// kernel heap cannot grow for ending the kernel.
#[inline]
pub(in crate::cell) fn may_copy(cell: &Cell) -> bool {
    cell.threads.len() <= FEW_THREADS || room_for_threads(cell.threads.len())
}
