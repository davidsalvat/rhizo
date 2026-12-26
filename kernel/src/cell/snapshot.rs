//! Suspending, resuming and forking cells, and templates (specs
//! `snapshots` and `fork`).

use super::*;
use rhizo_hal::Console as _;
use rhizo_snapshot::UNKNOWN_GENERATION;

/// How [`Host::resume`] restores memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    /// Every page before the cell runs.
    Eager,
    /// Each page the first time it is touched.
    Lazy,
}

/// Readies `snapshot`, decoded from a file and capped to what a cell the
/// host starts gets, for a placement under a parent (design D13 of
/// `add-cell-hierarchy`): it enters the tree as a root before the host
/// places it, and there it holds a new cell's limits, never those its bytes
/// claim. Its placement then carves its limits from the parent's budget.
/// Without this, a file claiming a larger limit than the kernel can set
/// aside could not be placed under any parent, however small the limits
/// the host gives it there.
#[cfg_attr(
    not(any(feature = "control", feature = "ktest")),
    allow(dead_code, reason = "used by the control kernel and in-kernel tests")
)]
pub fn to_place(snapshot: &mut Snapshot) {
    let files = snapshot.state().quota.files;
    snapshot.set_quota(Quota {
        files,
        ..Quota::DEFAULT
    });
    let spec = rhizo_cap::Spec {
        limits: rhizo_cap::Limits::UNLIMITED,
        ..snapshot.tree().spec
    };
    snapshot.set_tree(&spec);
}

/// Before the threads of `live`, which no CPU runs, are kept without the
/// progress of their calls: a memory call cut half way is made again from
/// its start (design D2 of `bound-long-calls`). `false`: no memory for it.
fn undo_cut(live: &mut Live) -> bool {
    if live.cell.threads.open == 0 {
        return true;
    }
    live.clean = 0;
    let frames = &mut cell_frames(&live.frames);
    sharing(live.shares, || {
        live.abi
            .undo_cut::<Format>(&mut live.cell, &mut DirectMap, &mut CpuTlb, frames)
    })
}

impl Host {
    /// Suspends live cell `id` into a snapshot and frees all its memory
    /// (spec `snapshots`). Its captured output stays with the host.
    pub fn suspend(&mut self, id: u32) -> Option<Snapshot> {
        let _p = cost::scope(Part::Spawn);
        // The snapshot lives in the kernel heap, and pages still pending from
        // a lazy resume need frames first: refuse what would not fit
        // (design D2 of `add-memory-accounting`); the cell keeps running.
        let (mut live, wake) = self.take_cell(id)?;
        if !undo_cut(&mut live) {
            self.requeue(live, wake);
            return None;
        }
        // Its writable pages are its own: their frames pass to the snapshot
        // (design D2 of `incremental-suspend`), but for its wipe ranges'.
        // Any other page may be copied.
        let wiped = live.demand.wx.wiped();
        let copied = |virt: u64, size: PageSize, flags: PageFlags| {
            let end = virt + size.bytes();
            !flags.is_writable() || wiped.iter().any(|&(s, e)| virt < e && s < end)
        };
        let mut bytes = 0;
        // A tracked cell's clean pages are writable as it sees them: their
        // frames pass to the snapshot too (change `diff-save`).
        PageTable::<Format>::from_root(live.cell.root).for_each_lower_leaf_marked(
            &DirectMap,
            live.cell.tracked,
            &mut |virt, _, size, flags| {
                if copied(virt, size, flags) {
                    bytes += size.bytes();
                }
            },
        );
        if let Some(lazy) = &live.demand.lazy {
            bytes += 2 * lazy.pending_bytes();
        }
        // Its files are copied into the snapshot too, encoded: as many
        // bytes as the pages that hold them, or more.
        bytes += live.fs.encoded_len() as u64;
        // What its memory limit leaves is its own (design D4 of
        // `add-cell-hierarchy`): its snapshot stays charged to it.
        if !may_take(&live.frames, bytes) {
            self.requeue(live, wake);
            return None;
        }
        let pt = PageTable::<Format>::from_root(live.cell.root);
        if let Some(lazy) = live.demand.lazy.as_mut()
            && !lazy.finish(&pt, &live.frames)
        {
            self.requeue(live, wake);
            return None;
        }
        let on_disk = live.fs.on_disk();
        // Counted while it is suspended only.
        let parked = if on_disk { live.fs.parked_cost() } else { 0 };
        if on_disk && !volumes::may_park(&live) {
            self.requeue(live, wake);
            return None;
        }
        sync_fp(&mut live, true);
        // Its handles first, while its sockets still hold their endpoints
        // (format versions 12 and 13, design D13 of `add-cell-hierarchy`).
        let mut handles = match any_handles() {
            true => self.handles_of(id, &live.fs),
            false => rhizo_snapshot::Handles::default(),
        };
        // Its model sessions, their KV mapped for the capture (design D10
        // of `add-accelerators`); its tables are freed with it below.
        if accel::any_session() && !handles.handles.is_empty() {
            handles.sessions = self.save_sessions(id, &live);
            // A session's socket is its record's alone (its endpoint comes
            // back from its park all the same).
            if !handles.sessions.is_empty() {
                let sessions: Vec<u32> = handles.sessions.iter().map(|s| s.socket).collect();
                handles.handles.retain(|h| {
                    h.kind != rhizo_snapshot::HandleKind::Endpoint
                        || h.socket.is_none_or(|i| !sessions.contains(&i))
                });
            }
        }
        let (files, sockets) = export_sockets(&live.fs, id);
        // KV frames the kernel keeps go with their last holder (task 2.3
        // of `add-accelerators`).
        let release: rhizo_snapshot::Release =
            match handles.sessions.iter().any(|s| !s.kv.is_empty()) {
                true => accel::release_kv,
                false => release_frame,
            };
        // Refers to the pages it shares instead of copying them (design D1
        // of `add-shared-snapshots`); its tables become its own first, under
        // the lock of shared tables when it has some.
        let mut snapshot = sharing(live.shares, || {
            Snapshot::capture::<Format>(
                user::MACHINE,
                &live.cell,
                &live.deadlines,
                &live.demand.wx,
                &files,
                &sockets,
                &handles,
                now_ns(),
                &mut DirectMap,
                &mut KernelFrames,
                release,
                true,
            )
        });
        self.record_tree(&mut snapshot, id);
        cpu::record(&mut snapshot, live.cell.cpu);
        self.pause_deadline(id);
        if on_disk {
            volumes::park(id, &mut live.fs);
        }
        // Files never changed: its resume shares them again without
        // comparing their bytes.
        if files.shares_with(&no_files()) {
            snapshot.mark_plain_files();
        }
        let (used, limit) = (live.frames.used(), live.frames.limit());
        self.suspended.push(Suspended {
            id,
            cpu_ns: live.cell.cpu_ns,
            frames: used,
            // Its tables are counted as they come back.
            heap: (live.frames.heap()).saturating_sub(parked + live.fs.own_bytes()),
            sockets: live.fs.sockets_held(),
            resized: false,
        });
        // What its limit leaves stays set aside for it (design D4).
        if limit < Quota::NONE.frames() {
            let meter = core::mem::replace(&mut live.frames, Meter::new(0, u64::MAX));
            self.held_aside.push((id, meter));
        }
        self.end(live, Ending::Suspended);
        Some(snapshot)
    }

    /// Resumes `snapshot` as a new live cell (new identifier and tag) that
    /// continues exactly where the snapshot was taken: its threads waiting
    /// on descriptors make their calls again with the time they had left
    /// (design D5 of `snapshots-on-disk`). Gives the snapshot back if
    /// memory cannot hold the cell (eagerly: all its pages).
    pub fn resume(
        &mut self,
        snapshot: Snapshot,
        mode: Resume,
        capture: bool,
        echo: bool,
    ) -> Result<u32, Snapshot> {
        self.resume_with(snapshot, mode, (capture, echo), None)
    }

    /// [`resume`](Self::resume) of a snapshot loaded from bytes with what
    /// `binds` gives it under its labels, before it first runs: accelerator
    /// handles for its model sessions (design D10 of `add-accelerators`) and
    /// volumes, attached by now, for those it recorded (design D8 of
    /// `add-volumes`). A volume refused gives the snapshot back; those that
    /// no cell holds then are detached.
    pub fn resume_bound(
        &mut self,
        snapshot: Snapshot,
        mode: Resume,
        capture: bool,
        echo: bool,
        binds: &mut Binds<'_>,
    ) -> Result<u32, Snapshot> {
        let recorded =
            binds.volumes.is_empty() || Self::volumes_recorded(&[snapshot.handles()], binds);
        let resumed = match recorded {
            true => self.resume_with(snapshot, mode, (capture, echo), Some(binds)),
            false => Err(snapshot),
        };
        if resumed.is_err() {
            self.unbind_volumes(binds);
        }
        resumed
    }

    fn resume_with(
        &mut self,
        snapshot: Snapshot,
        mode: Resume,
        output: (bool, bool),
        binds: Option<&mut Binds<'_>>,
    ) -> Result<u32, Snapshot> {
        let _p = cost::scope(Part::Spawn);
        // A cell suspended here keeps its node, and its network's policy
        // (design D7); a loaded one starts with none, unless placed.
        let origin = snapshot.origin();
        let policy = has_policies() && self.is_suspended(origin);
        let mut live = self.restore(snapshot, mode, output, binds)?;
        if !self.held_signals.is_empty() {
            self.post_held(origin, &mut live);
        }
        if policy {
            resume_network(origin, live.cell.id);
        }
        let id = live.cell.id;
        self.resume_deadline(id);
        // New to the scheduler: `file` lets its threads waiting on
        // descriptors make their calls again.
        self.admit(|s| file(s, None, live));
        Ok(id)
    }

    /// Makes `snapshot` a template (spec `fork`), restored eagerly and never
    /// run (design D3 of `snapshots-on-disk`); returns its identifier, or
    /// gives the snapshot back if memory cannot hold it.
    #[cfg_attr(
        not(any(feature = "control", feature = "ktest")),
        allow(dead_code, reason = "used by the control kernel and in-kernel tests")
    )]
    pub fn load_template(&mut self, snapshot: Snapshot) -> Result<u32, Snapshot> {
        let _p = cost::scope(Part::Spawn);
        let live = self.restore(snapshot, Resume::Eager, (false, false), None)?;
        free_tag(live.tag);
        let id = live.cell.id;
        self.keep_template(*live);
        Ok(id)
    }

    /// Puts `live`, which never runs again, among the templates. What a
    /// child's memory limit leaves stays set aside, for its parent gets the
    /// limit back once the template goes; a root's pages are the host's and
    /// its limit nobody's (design D3 of `count-inherited-memory`).
    fn keep_template(&mut self, live: Live) {
        let Live {
            cell,
            fs,
            demand,
            frames,
            ..
        } = live;
        if frames.limit() < Quota::NONE.frames() && !self.is_root(cell.id) {
            self.held_aside.push((cell.id, frames));
        }
        self.templates.push((cell, fs, demand.wx));
    }

    /// The live cell `snapshot` holds, not yet scheduled; loaded from
    /// bytes, with what `binds` gives it
    /// ([`resume_bound`](Self::resume_bound)).
    pub(super) fn restore(
        &mut self,
        snapshot: Snapshot,
        mode: Resume,
        (capture, echo): (bool, bool),
        mut binds: Option<&mut Binds<'_>>,
    ) -> Result<Box<Live>, Snapshot> {
        // Suspended here: it takes back what it held (design D13). Its record
        // goes last, where it stays unless the cell is made: until then
        // nothing here suspends, ends or resumes another.
        let origin = snapshot.origin();
        let at = self.suspended.iter().position(|s| s.id == origin);
        let back = at.is_some();
        if let Some(at) = at {
            let last = self.suspended.len() - 1;
            if at != last {
                self.suspended.swap(at, last);
            }
        }
        // A profile this CPU cannot keep makes nothing (design D5 of
        // `add-cpu-profile`).
        let Ok(profile) = cpu::kept(&snapshot, back) else {
            return Err(snapshot);
        };
        if mode == Resume::Eager {
            let bytes = (0..snapshot.pages())
                .map(|i| snapshot.page(i))
                .filter(|p| matches!(p.data, Data::Bytes(_)))
                // Those are dropped below.
                .filter(|p| !rhizo_cell::reaches_kv(p.virt, p.virt + 1))
                .map(|p| p.size.bytes())
                .sum::<u64>();
            // A suspended cell's reservation, set aside, is its own.
            let aside = self.aside(origin) * FRAME_SIZE;
            if !cells_may_take(bytes.saturating_sub(aside)) {
                return Err(snapshot);
            }
        }
        let Some(id) = new_id() else {
            return Err(snapshot);
        };
        let Ok(pt) = PageTable::<Format>::new(&mut DirectMap, &mut || KernelFrames.alloc()) else {
            return Err(snapshot);
        };
        if user::CELL_ROOT_HAS_KERNEL_HALF {
            pt.share_upper_half(&mut DirectMap, &user::cell_kernel_half());
        }
        let now = now_ns();
        let mut cell = snapshot.cell(id, pt.root(), now);
        cell.cpu = profile;
        // A resume or a load is a copy (design D22 of `add-cell-hierarchy`);
        // the snapshot holds its wipe ranges as zeros. Each load of bytes,
        // which may be loaded many times, draws its own generation.
        cell.generation = if snapshot.origin() == 0 || cell.generation == UNKNOWN_GENERATION {
            loaded_generation(cell.generation)
        } else {
            cell.generation + 1
        };
        // Apart from `cell`, whose address a call would take: every resume
        // would then copy all of it.
        let mut signals = None;
        if snapshot.has_signals() {
            signals = signals::recorded(&snapshot, now);
            if signals.is_none() {
                space::destroy(pt, &mut DirectMap, &mut KernelFrames);
                return Err(snapshot);
            }
        }
        if !self.enter_restored(&mut cell, &snapshot, back) {
            space::destroy(pt, &mut DirectMap, &mut KernelFrames);
            return Err(snapshot);
        }
        let mut lazy = Lazy::new(snapshot);
        // The KV range the kernel mapped for the capture never comes back
        // (design D10 of `add-accelerators`): the cell never runs with it.
        // Only a suspend with sessions open maps it, and they stay open
        // while the cell is suspended; a snapshot from bytes may hold
        // anything there (change `kv-range-stays-empty`).
        if (origin == 0 || accel::any_session() && lazy.snapshot().has_handles())
            && accel::has_kv_pages(lazy.snapshot())
        {
            lazy.discard(
                rhizo_cell::KV_BASE,
                rhizo_cell::KV_END - rhizo_cell::KV_BASE,
            );
        }
        // Resumed into another domain than it was taken in (a suspended
        // cell moved meanwhile, a copy of a template's snapshot), it first
        // stops referring to its old domain's frames (design D21 of
        // `add-cell-hierarchy`). One comparison otherwise, the snapshot
        // where it is.
        if cell.domain != lazy.snapshot().domain() {
            if !self.moved(lazy.snapshot_mut(), &cell) {
                space::destroy(pt, &mut DirectMap, &mut KernelFrames);
                return Err(lazy.into_snapshot());
            }
            // A bundle's members get theirs once each has its number.
            if let Some(state) = &mut signals
                && !binds.as_deref().is_some_and(|b| b.bundle)
            {
                let own = (lazy.snapshot().tree().pid, cell.pid);
                signals::moved(&mut state.signals, &[own]);
            }
        }
        let mut heap = 0;
        if back {
            let held = self.suspended.pop(); // its meter counts it from now on
            debug_assert!(
                held.as_ref().is_some_and(|s| s.id == origin),
                "another's record"
            );
            heap = held.map_or(0, |s| s.heap);
        }
        // Restored once and dropped: the frames it alone holds come back
        // as they were (design D3 of `incremental-suspend`).
        lazy.give_back();
        let snapshot = lazy.snapshot();
        let deadlines = snapshot.deadlines(now);
        let (mut fs, tables) = files_of(snapshot);
        heap += tables;
        // Before its memory: refused, the snapshot is still whole.
        if let Some(binds) = binds.as_deref_mut()
            && !binds.volumes.is_empty()
            && origin == 0
        {
            if !self.bind_volumes(id, &mut fs, &snapshot.handles().handles, binds) {
                self.cell_left(id, Ending::Killed);
                self.leave_restored(&cell, origin);
                space::destroy(pt, &mut DirectMap, &mut KernelFrames);
                return Err(lazy.into_snapshot());
            }
            cell.exposed |= fs.on_disk();
        }
        if snapshot.has_sockets() {
            import_sockets(&mut fs, &snapshot.sockets(), id, back.then_some(origin));
        }
        let wx = snapshot.wx();
        // Lazily, each page comes back on its first touch: a frame given
        // back is mapped then, without a copy (design D3 of
        // `incremental-suspend`).
        let mut used = 1; // the root
        if mode == Resume::Eager {
            let meter = Meter::new(used, u64::MAX);
            // Short of frames, what is left stays pending, restored lazily.
            let _ = lazy.finish(&pt, &meter);
            used = meter.used();
        }
        let memory = core::mem::replace(&mut cell.quota.memory, u64::MAX);
        let mut live = self.new_live(cell, capture, echo, fs, used);
        if memory != u64::MAX || back && !self.held_aside.is_empty() {
            self.limit_resumed(&mut live, memory, if back { origin } else { id });
        }
        if heap != 0 {
            live.frames.bring(heap);
            if back {
                accel::credits_follow(origin, id);
            }
        }
        if back && any_handles() {
            self.handles_back(origin, id, lazy.snapshot(), &mut live.fs);
            if accel::any_session() {
                self.resume_sessions(id, &live, lazy.snapshot());
            }
        } else if origin != 0 && any_handles() && self.tree.get().get(origin).is_some() {
            // A copy of a template (spec `fork`, what a copy holds).
            self.copy_handles(origin, &[], core::slice::from_mut(&mut live));
            self.copy_views(&mut live, origin, lazy.snapshot());
        } else if let Some(binds) = binds
            && !binds.accels.is_empty()
            && origin == 0
        {
            binds.accel_refused = self.load_sessions(&mut live, lazy.snapshot(), binds.accels);
        }
        // Live mount points no view came back to (format version 13,
        // design D11): plain directories, holding the files of a volume it
        // owned.
        if live.fs.has_detached() {
            live.wait_again();
            live.fs.forget_detached();
        }
        // Loaded from bytes, its files are its own (a template's copies
        // share the template's).
        if !back && self.tree.get().get(origin).is_none() {
            live.frames.bring(rhizo_abi::files_hold(&live.fs));
        }
        if live.frames.limit() < Quota::NONE.frames() {
            live.frames.expect(lazy.needs());
        }
        // Not `then_some`, which copies it once more.
        if lazy.left > 0 {
            live.demand.lazy = Some(lazy);
        }
        live.demand.wx = wx;
        live.deadlines = deadlines;
        if let Some(state) = signals {
            signals::restored(&mut live, state, back);
        }
        Ok(live)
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
        } = self.copies(id, n, true)?;
        if !self.enter_copies(id, &mut children) {
            // All or nothing: the children made so far never ran.
            if limited && let Some(child) = children.first() {
                let own = child.cell.quota.memory;
                memory::RESERVE.add(-self.copy_holds(id, own) * n as i64);
            }
            for child in &children {
                Self::discard(child);
            }
            return None;
        }
        if limited && !self.copies_entered(id, &mut children) {
            return None;
        }
        if any_handles() {
            self.copy_handles(id, &ends, &mut children);
        }
        drop(aside);
        let ids: Vec<u32> = children.iter().map(|c| c.cell.id).collect();
        // Copies have their source's egress policy (design D7).
        self.enter_networks(ids.iter().copied());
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
    /// or, for `siblings` (copies placed beside it), the kernel cannot
    /// take them.
    #[inline(always)]
    pub(super) fn copies(&mut self, id: u32, n: usize, siblings: bool) -> Option<Copies> {
        let (mut parent, wake) = self.take_cell(id)?;
        let memory = parent.cell.quota.memory;
        let limited = memory != u64::MAX;
        let mut wipe = siblings;
        if limited {
            if siblings && !self.admits_copies(id, n) {
                self.requeue(parent, wake);
                return None;
            }
            if !siblings || !self.is_root(id) {
                // The copies' limits come out of its parent's (a cell's own
                // copy: out of its own) once they are in the tree.
                parent.cell.quota.memory = u64::MAX;
                wipe = false;
            } else {
                memory::RESERVE.add(self.copy_holds(id, memory) * n as i64);
            }
        }
        let pt = PageTable::<Format>::from_root(parent.cell.root);
        // Pages still pending from a lazy resume come back first; short of
        // frames, no copy is made and the cell keeps the rest pending.
        if let Some(lazy) = parent.demand.lazy.as_mut()
            && !lazy.finish(&pt, &parent.frames)
        {
            if limited && wipe {
                memory::RESERVE.add(-self.copy_holds(id, memory) * n as i64);
            }
            parent.cell.quota.memory = memory;
            self.requeue(parent, wake);
            return None;
        }
        parent.demand.lazy = None;
        sync_fp(&mut parent, false);
        let ends: Vec<u32> = match any_handles() {
            true => parent.fs.sockets().collect(),
            false => Vec::new(),
        };
        // Design D3 of `bound-file-copies`.
        let handles = any_handles() && self.holds_handles(id);
        let aside = hold_for_copies(&parent.fs, handles, n);
        let mut children = Vec::with_capacity(n);
        for _ in 0..n {
            if aside.is_none() || !may_copy(&parent.cell) {
                break;
            }
            let Some(child) = self.child_of(
                parent.cell.clone(),
                parent.fs.clone(),
                parent.demand.wx.clone(),
                (parent.output.is_some(), parent.echo),
                wipe,
            ) else {
                break;
            };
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
            if limited && wipe {
                memory::RESERVE.add(-self.copy_holds(id, memory) * n as i64);
            }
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

    /// Gives `live`, just resumed, its memory limit `memory` and its module
    /// budget, out of what was set aside for it as cell `held`, if
    /// something was, in one change.
    #[cold]
    #[inline(never)]
    fn limit_resumed(&mut self, live: &mut Live, memory: u64, held: u32) {
        live.cell.quota.memory = memory;
        let more = live.frames.move_limit(live.cell.quota.frames())
            + live.frames.move_budget(self.module_frames(live.cell.id));
        let aside = self.take_aside(held).map_or(0, |m| m.end());
        memory::RESERVE.add(more - aside as i64);
    }

    /// Frees the memory, tag and sockets of a cell that never ran, leaving
    /// no trace (no [`Finished`]). What its limit set aside stays so.
    pub(super) fn discard(live: &Live) {
        free_tag(live.tag);
        release_sockets(&live.fs, live.cell.id, true);
        sharing(true, || {
            space::destroy(
                PageTable::<Format>::from_root(live.cell.root),
                &mut DirectMap,
                &mut cell_frames(&live.frames),
            )
        });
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
    /// ([`wipe_copy`]).
    pub(super) fn child_of(
        &mut self,
        mut cell: Cell,
        fs: Fs,
        wx: WxRanges,
        (capture, echo): (bool, bool),
        wipe: bool,
    ) -> Option<Box<Live>> {
        let id = new_id()?;
        let pt = PageTable::<Format>::from_root(cell.root);
        let child = pt.fork_lower_half(&mut DirectMap, &mut KernelFrames).ok()?;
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

    /// Puts back a cell taken out of the scheduler: asleep until `wake`, or
    /// runnable.
    pub(super) fn requeue(&mut self, live: Box<Live>, wake: Option<u64>) {
        self.admit(|s| match wake {
            Some(at) => s.sched.sleep(live, at),
            None => {
                s.sched.place(live);
            }
        });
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
        let undone = undo_cut(&mut live);
        let lazy = live.demand.lazy.as_mut();
        if !undone || lazy.is_some_and(|l| !l.finish(&pt, &live.frames)) {
            self.requeue(live, wake);
            return false;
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
        let mut bytes = 0;
        PageTable::<Format>::from_root(cell.root)
            .for_each_lower_leaf(&DirectMap, &mut |_, _, size, _| bytes += size.bytes());
        // The snapshot and its export each hold its pages and its files.
        if !cells_may_take(2 * (bytes + fs.encoded_len() as u64)) {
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
            )
        });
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
        self.ends.push(End { id, cpu_ns, aside });
        self.settle();
        true
    }

    /// Drops template `id` without applying it to the tree; returns the CPU
    /// time it used before it was one and the frames still set aside for it,
    /// `None` if it did not exist.
    pub(super) fn remove_template(&mut self, id: u32) -> Option<(u64, u64)> {
        let index = self.templates.iter().position(|(c, ..)| c.id == id)?;
        let (template, fs, _) = self.templates.swap_remove(index);
        self.forget_modules(template.id);
        let meter = self.take_aside(template.id);
        self.end_template_memory(template.id, template.root, meter.as_ref());
        release_sockets(&fs, template.id, true);
        drop(fs); // what it has open on volumes, while they are attached
        self.cell_left(template.id, Ending::Killed);
        Some((template.cpu_ns, meter.map_or(0, |m| m.end())))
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
        match cell.quota.memory == u64::MAX && !any_handles() && !fs.has_sockets() {
            true => self.copy_template(id, index, None, (capture, echo)),
            false => self.copy_held(id, index, (capture, echo)),
        }
    }

    /// [`copy_template`](Self::copy_template) for the other copies, with
    /// the memory for what the kernel changes in them held until it has
    /// (design D3 of `bound-file-copies`).
    #[inline(never)]
    fn copy_held(&mut self, id: u32, index: usize, out: (bool, bool)) -> Option<u32> {
        let memory = self.templates[index].0.quota.memory;
        let limited = memory != u64::MAX;
        crate::arch::console::BootConsole.write_bytes(
            alloc::format!(
                "PROBE copy_held free {} reserve {}\n",
                memory::free_for_cells(),
                memory::RESERVE.frames()
            )
            .as_bytes(),
        );
        if limited && !self.admits_copies(id, 1) {
            crate::arch::console::BootConsole.write_bytes(
                alloc::format!(
                    "PROBE NOT ADMITTED free {} reserve {}\n",
                    memory::free_for_cells(),
                    memory::RESERVE.frames()
                )
                .as_bytes(),
            );
            return None;
        }
        let held = Held::new(match limited {
            true => self.copy_holds(id, memory),
            false => 0,
        });
        let handles = any_handles() && self.holds_handles(id);
        crate::arch::console::BootConsole.write_bytes(
            alloc::format!(
                "PROBE admitted free {} reserve {}\n",
                memory::free_for_cells(),
                memory::RESERVE.frames()
            )
            .as_bytes(),
        );
        let _aside = hold_for_copies(&self.templates[index].1, handles, 1)?;
        crate::arch::console::BootConsole.write_bytes(
            alloc::format!(
                "PROBE files held free {} reserve {}\n",
                memory::free_for_cells(),
                memory::RESERVE.frames()
            )
            .as_bytes(),
        );
        self.copy_template(id, index, Some(held), out)
    }

    /// A new cell from template `id`, at `index`, with what it holds beside
    /// its limit: `None` for a plain copy, which has no memory limit and in
    /// which the kernel changes nothing. Inlined, so that plain copies carry
    /// nothing of the others.
    #[inline(always)]
    fn copy_template(
        &mut self,
        id: u32,
        index: usize,
        held: Option<Held>,
        out: (bool, bool),
    ) -> Option<u32> {
        let (cell, fs, wx) = &self.templates[index];
        let (mut cell, fs, wx) = (cell.clone(), fs.clone(), wx.clone());
        let limited = held.is_some() && cell.quota.memory != u64::MAX;
        let handles = held.is_some() && any_handles();
        let ends: Vec<u32> = match handles {
            true => fs.sockets().collect(),
            false => Vec::new(),
        };
        let carved = limited && !self.is_root(id);
        if carved {
            cell.quota.memory = u64::MAX; // until it is in the tree
        }
        let mut child = self.child_of(cell, fs, wx, out, !carved)?;
        child.expire_timers();
        let mut copies = [child];
        if !self.enter_copies(id, &mut copies) {
            crate::arch::console::BootConsole.write_bytes(
                alloc::format!(
                    "PROBE NOT ENTERED free {} reserve {}\n",
                    memory::free_for_cells(),
                    memory::RESERVE.frames()
                )
                .as_bytes(),
            );
            Self::discard(&copies[0]);
            return None;
        }
        if let Some(held) = held {
            held.entered();
        }
        if limited && !self.copies_entered(id, &mut copies) {
            crate::arch::console::BootConsole.write_bytes(
                alloc::format!(
                    "PROBE NOT copies_entered free {} reserve {}\n",
                    memory::free_for_cells(),
                    memory::RESERVE.frames()
                )
                .as_bytes(),
            );
            return None;
        }
        if handles {
            self.copy_handles(id, &ends, &mut copies);
        }
        let [child] = copies;
        let child_id = child.cell.id;
        self.resume_deadline(child_id);
        self.enter_networks(core::iter::once(child_id));
        self.admit(|s| file(s, None, child));
        Some(child_id)
    }
}

/// Frames held in [`memory::RESERVE`] for a copy of a root beside its limit
/// ([`Host::copy_holds`]) from its admission on. Given back when dropped.
struct Held(i64);

impl Held {
    fn new(frames: i64) -> Self {
        memory::RESERVE.add(frames);
        Self(frames)
    }

    /// The copy is in the tree: [`Host::copies_entered`] takes them over.
    fn entered(self) {
        core::mem::forget(self);
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        memory::RESERVE.add(-self.0);
    }
}

/// Copies of a live cell, made by [`Host::copies`].
pub(super) struct Copies {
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
    /// hold the contents of the others.
    #[cold]
    #[inline(never)]
    fn moved(&mut self, snapshot: &mut Snapshot, cell: &Cell) -> bool {
        // Frames it alone holds are no domain's but its own (design D6 of
        // `incremental-suspend`): kept, not copied.
        let mut public = self.public_frames();
        let mut keep = |phys, size| !KernelFrames.is_shared(phys, size) || public(phys);
        let copied: u64 = (0..snapshot.pages())
            .map(|i| snapshot.page(i))
            .filter(|p| matches!(p.data, Data::Frame(phys) if !keep(phys, p.size)))
            .map(|p| p.size.bytes())
            .sum();
        let aside = self.aside(snapshot.origin()) * FRAME_SIZE;
        if !cells_may_take(copied.saturating_sub(aside)) {
            self.leave_restored(cell, snapshot.origin());
            return false;
        }
        snapshot.move_to(cell.domain, &DirectMap, &mut keep);
        true
    }
}

/// Makes the wipe ranges of `live`, a copy that never ran, read as zero
/// (design D22 of `add-cell-hierarchy`), within its memory limit; returns
/// whether it could. Kept out of line: copies of cells without ranges never
/// come here.
#[cold]
#[inline(never)]
pub(super) fn wipe_copy(live: &Live) -> bool {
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

/// The copy generation of a cell loaded from bytes, which can be loaded
/// any number of times: drawn from the kernel's generator, never `saved`
/// (the generation the bytes hold, [`UNKNOWN_GENERATION`] for a version-10
/// file), so two loads of one file differ but with chance 2^-62. Never 0,
/// and below 2^62, so later copies counting up from it stay far from
/// [`UNKNOWN_GENERATION`].
fn loaded_generation(saved: u64) -> u64 {
    loop {
        let mut word = [0u8; 8];
        RANDOM.with(|g| g.fill(&mut word));
        let generation = (u64::from_le_bytes(word) >> 2) | 1;
        if generation != saved {
            return generation;
        }
    }
}

/// Threads a copy takes without asking: their table (under 60 KiB) fits
/// in what the kernel keeps free for itself.
const FEW_THREADS: usize = 64;

/// Whether `cell` may be copied: its thread table, which a cell of
/// thousands of threads makes megabytes long, fits. Otherwise the copy
/// fails as it does for lack of frames, instead of an allocation the
/// kernel heap cannot grow for ending the kernel.
#[inline]
pub(super) fn may_copy(cell: &Cell) -> bool {
    cell.threads.len() <= FEW_THREADS || room_for_threads(cell.threads.len())
}

#[cold]
#[inline(never)]
fn room_for_threads(threads: usize) -> bool {
    let table = (threads * core::mem::size_of::<rhizo_cell::threads::Thread>()) as u64;
    // And their signal entries.
    cells_may_take(table + threads as u64 * rhizo_cell::signals::Signals::THREAD_BYTES)
}
