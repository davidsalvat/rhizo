//! A cell resumed from its snapshot.

use super::*;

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
pub(super) fn undo_cut(live: &mut Live) -> bool {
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
        let recorded = binds.volumes.is_empty()
            || recorded_handles(&snapshot).is_some_and(|h| Self::volumes_recorded(&[h], binds));
        let resumed = match recorded {
            true => self.resume_with(snapshot, mode, (capture, echo), Some(binds)),
            false => Err(snapshot),
        };
        if resumed.is_err() {
            self.unbind_volumes(binds);
        }
        resumed
    }

    pub(super) fn resume_with(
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

    /// The live cell `snapshot` holds, not yet scheduled; loaded from
    /// bytes, with what `binds` gives it
    /// ([`resume_bound`](Self::resume_bound)).
    pub(in crate::cell) fn restore(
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
        // One suspended here with a memory limit takes what it needs out of
        // what is set aside for it, as a copy does
        // ([`child_of`](Self::child_of)): others that took all they could are
        // no reason to refuse it.
        let limited = back && self.held_aside.iter().any(|h| h.0 == origin);
        let left = limited.then(|| self.aside(origin) * FRAME_SIZE);
        // The note of its files counts against its limit until it is read
        // below: what the limit has less for it is no reason to refuse.
        let note = match limited {
            true => (self.suspended.last()).map_or(0, |s| s.note().next_multiple_of(FRAME_SIZE)),
            false => 0,
        };
        // All that is decoded below, asked for before any of it is (design D1
        // of `resume-files-once`); what is not taken goes back as this
        // returns. The files of a cell a save reads are in the save's.
        let room = snapshot.restore_room_beside(&self.lent);
        let Some(_aside) = hold_sparing(room, left, SPARE + note) else {
            return Err(snapshot);
        };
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
            let aside = (self.aside(origin) * FRAME_SIZE + note).saturating_sub(room);
            if bytes > aside && !cells_may_take(bytes - aside) {
                return Err(snapshot);
            }
        }
        let Some(id) = new_id() else {
            return Err(snapshot);
        };
        let mut root = || {
            KernelFrames
                .alloc()
                .or_else(|| limited.then(|| cell_frames(&Meter::new(0, 1)).alloc())?)
        };
        let pt = match user::CELL_ROOT_HAS_KERNEL_HALF {
            true => {
                let kernel = user::cell_kernel_half();
                PageTable::<Format>::with_upper_half(&mut DirectMap, &mut root, &kernel)
            }
            false => PageTable::<Format>::new(&mut DirectMap, &mut root),
        };
        let Ok(pt) = pt else {
            return Err(snapshot);
        };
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
            signals = Some(snapshot.signal_state(now));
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
        let kv_len = rhizo_cell::KV_END - rhizo_cell::KV_BASE;
        let has_kv = (origin == 0 || accel::any_session() && lazy.snapshot().has_handles())
            && accel::has_kv_pages(lazy.snapshot());
        if has_kv {
            lazy.discard(rhizo_cell::KV_BASE, kv_len);
        }
        // Resumed into another domain than it was taken in (a suspended
        // cell moved meanwhile, a copy of a template's snapshot), it first
        // stops referring to its old domain's frames (design D21 of
        // `add-cell-hierarchy`). One comparison otherwise, the snapshot
        // where it is.
        if cell.domain != lazy.snapshot().domain() {
            if !self.moved(lazy.snapshot_mut(), &cell, room) {
                space::destroy(pt, &mut DirectMap, &mut KernelFrames);
                return Err(lazy.into_snapshot());
            }
            // A bundle's members get theirs once each has its number.
            if let Some(state) = &mut signals
                && !binds.as_deref().is_some_and(|b| b.bundle)
            {
                // A lead keeps its crew's.
                let pid = match self.tree.get().has_procs(id) {
                    true => LEAD,
                    false => cell.pid,
                };
                let own = (lazy.snapshot().tree().pid, pid);
                signals::moved(&mut state.signals, &[own]);
            }
        }
        let (mut heap, mut queues) = (0, 0);
        let (mut uncounted, mut crew) = (None, None);
        if back {
            let held = self.suspended.pop(); // its meter counts it from now on
            debug_assert!(
                held.as_ref().is_some_and(|s| s.id == origin),
                "another's record"
            );
            if let Some(s) = held {
                (heap, queues, uncounted) = (s.heap, s.queues, s.uncounted);
                crew = s.crew;
            }
        }
        // Restored once and dropped: the frames it alone holds come back
        // as they were (design D3 of `incremental-suspend`).
        lazy.give_back();
        let snapshot = lazy.snapshot();
        let deadlines = snapshot.deadlines(now);
        let (mut fs, tables) = files_of(snapshot, &self.lent);
        heap += tables;
        match back {
            true => {
                if let Some(uncounted) = uncounted {
                    fs.set_uncounted_data(&uncounted);
                    heap = heap.saturating_sub(uncounted.bytes()); // freed here
                }
            }
            false if self.tree.get().get(origin).is_some() => fs.count_what_it_writes(),
            false => {}
        }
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
        let limit = core::mem::replace(&mut cell.quota.memory, u64::MAX);
        let mut live = self.new_live(cell, capture, echo, fs, 1); // its root
        if let Some(crew) = crew {
            crew.with(|c| c.lead_is(id));
            live.cell.pid = LEAD; // its crew's, not its domain's
            live.rare.crew = Some(crew);
        }
        if limit / FRAME_SIZE < Quota::NONE.frames() {
            lazy.count_in(&live.frames);
        }
        if heap != 0 {
            // Before its limit, which then never leaves what they take.
            live.frames.bring_queues(heap, queues);
        }
        if limit != u64::MAX || back && !self.held_aside.is_empty() {
            self.limit_resumed(&mut live, limit, if back { origin } else { id });
        }
        if let Some(meter) = lazy.snapshot().meter() {
            live.frames.join(meter);
            live.shares = true;
        }
        live.shares_public = true; // what it shares is not known
        if mode == Resume::Eager {
            // Short of frames, what is left stays pending, restored lazily.
            // Its limit refuses none of them: it held them before.
            let _ = lazy.finish(&pt, &live.frames);
        }
        if heap != 0 && back {
            accel::credits_follow(origin, id);
        }
        if back && any_handles() {
            self.handles_back(origin, id, lazy.snapshot(), live.fs.sole_mut());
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
            let had = live.fs.sole().names();
            binds.accel_refused = self.load_sessions(&mut live, lazy.snapshot(), binds.accels);
            // They count with its files, below.
            live.frames.credit(live.fs.sole().names() - had);
        }
        // Live mount points no view came back to (format version 13,
        // design D11): plain directories, holding the files of a volume it
        // owned, but for one whose links may be another cell's.
        if live.fs.sole().has_detached() {
            live.wait_again();
            live.fs.sole_mut().forget_detached(spin);
        }
        // Loaded from bytes, its files are its own (a template's copies
        // share the template's).
        if !back && self.tree.get().get(origin).is_none() {
            let queues = rhizo_abi::queues_hold(live.fs.sole());
            live.frames
                .bring_queues(rhizo_abi::files_hold(live.fs.sole()), queues);
        }
        // Not `then_some`, which copies it once more.
        if lazy.left > 0 {
            if has_kv {
                // Its sessions have read it, and it counts for nobody now.
                lazy.give_up(rhizo_cell::KV_BASE, kv_len);
            }
            lazy.snapshot_mut().forget_sections();
            live.demand.lazy = Some(lazy);
        } else {
            drop(lazy);
        }
        // Its files are held once from here on.
        crate::memory::own_is_back();
        live.demand.wx = wx;
        live.deadlines = deadlines;
        if let Some(state) = signals {
            signals::restored(&mut live, state, back);
        }
        Ok(live)
    }

    /// Gives `live`, just resumed, its memory limit `memory` and its module
    /// budget, out of what was set aside for it as cell `held`, if
    /// something was, in one change.
    #[cold]
    #[inline(never)]
    pub(super) fn limit_resumed(&mut self, live: &mut Live, memory: u64, held: u32) {
        live.cell.quota.memory = memory;
        let (budget, rooms) = self.module_frames(live.cell.id);
        let more = live.frames.move_limit(live.cell.quota.frames())
            + live.frames.move_budget(budget, rooms);
        let aside = self.take_aside(held).map_or(0, |m| m.end());
        self.put_aside(more - aside as i64);
    }

    /// Frees the memory, tag and sockets of a cell that never ran, leaving
    /// no trace (no [`Finished`]). What its limit set aside stays so: the
    /// caller gives it back, for a copy of a cell before this.
    pub(in crate::cell) fn discard(live: &Live) {
        // Its file blocks are all its source's.
        let blocks = if live.frames.shares_files() {
            live.fs.sole().blocks()
        } else {
            0
        };
        live.frames.gave_up_files(blocks);
        free_tag(live.tag);
        release_sockets(live.fs.sole(), live.cell.id, true);
        sharing(true, || {
            space::destroy(
                PageTable::<Format>::from_root(live.cell.root),
                &mut DirectMap,
                &mut cell_frames(&live.frames),
            )
        });
        if live.frames.is_family() {
            // What it counted below tables others share.
            let aside = live.frames.end();
            debug_assert_eq!(aside, 0, "its limit goes back first");
        }
    }

    /// Puts back a cell taken out of the scheduler: asleep until `wake`, or
    /// runnable.
    pub(in crate::cell) fn requeue(&mut self, live: Box<Live>, wake: Option<u64>) {
        self.admit(|s| match wake {
            Some(at) => s.sched.sleep(live, at),
            None => {
                s.sched.place(live);
            }
        });
    }
}

/// The copy generation of a cell loaded from bytes, which can be loaded
/// any number of times: drawn from the kernel's generator, never `saved`
/// (the generation the bytes hold, [`UNKNOWN_GENERATION`] for a version-10
/// file), so two loads of one file differ but with chance 2^-62. Never 0,
/// and below 2^62, so later copies counting up from it stay far from
/// [`UNKNOWN_GENERATION`].
pub(super) fn loaded_generation(saved: u64) -> u64 {
    loop {
        let mut word = [0u8; 8];
        RANDOM.with(|g| g.fill(&mut word));
        let generation = (u64::from_le_bytes(word) >> 2) | 1;
        if generation != saved {
            return generation;
        }
    }
}

pub(super) use rhizo_snapshot::FEW_THREADS;

#[cold]
#[inline(never)]
pub(super) fn room_for_threads(threads: usize) -> bool {
    let table = (threads * core::mem::size_of::<rhizo_cell::threads::Thread>()) as u64;
    // And their signal entries.
    cells_may_take(table + threads as u64 * rhizo_cell::signals::Signals::THREAD_BYTES)
}
