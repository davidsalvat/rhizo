//! Suspending, resuming and forking cells, and templates (specs
//! `snapshots` and `fork`).

mod copy;
mod restore;

use super::*;
pub(in crate::cell) use copy::*;
pub use restore::*;
use rhizo_snapshot::UNKNOWN_GENERATION;

impl Host {
    /// Before the host gives the suspended cell of `snapshot` its first
    /// memory limit: what that counts (design D2 of
    /// `count-inherited-memory`), so that no more is set aside than the cell
    /// may take. Without this call its whole limit is.
    #[cfg_attr(
        not(any(feature = "control", feature = "ktest")),
        allow(dead_code, reason = "used by the control kernel and in-kernel tests")
    )]
    pub fn count_suspended(&mut self, snapshot: &Snapshot) {
        let id = snapshot.origin();
        if self.held_aside.iter().any(|h| h.0 == id) {
            return;
        }
        if let Some(s) = self.suspended.iter_mut().find(|s| s.id == id) {
            let own = match snapshot.meter().is_some() {
                true => s.frames,
                false => own_pages(snapshot) + s.heap.div_ceil(FRAME_SIZE),
            };
            s.first = (own, tables_of(snapshot));
        }
    }

    /// Counts what the suspend of cell `id` noted of its files, once what it
    /// held for that is let go of: past the limit too, as it is there.
    #[cold]
    #[inline(never)]
    fn count_note(&mut self, id: u32) {
        if let Some(at) = self.suspended.iter().rposition(|s| s.id == id) {
            let (was, heap) = (self.suspended[at].frames, self.suspended[at].heap);
            self.recount(at, heap + self.suspended[at].note());
            let s = &mut self.suspended[at];
            s.first.0 += s.frames - was;
        }
    }

    /// Suspends live cell `id` into a snapshot and frees all its memory
    /// (spec `snapshots`). Its captured output stays with the host.
    pub fn suspend(&mut self, id: u32) -> Option<Snapshot> {
        let _p = cost::scope(Part::Spawn);
        // The snapshot lives in the kernel heap, and pages still pending from
        // a lazy resume need frames first: refuse what would not fit
        // (design D2 of `add-memory-accounting`); the cell keeps running.
        let (mut live, wake) = self.take_cell(id)?;
        if live.fs.one().is_none() || !frames::counts_alone(&mut live) || !undo_cut(&mut live) {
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
        let (mut bytes, mut pages) = (0, 0);
        // A tracked cell's clean pages are writable as it sees them: their
        // frames pass to the snapshot too (change `diff-save`).
        PageTable::<Format>::from_root(live.cell.root).for_each_lower_leaf_marked(
            &DirectMap,
            live.cell.tracked,
            &mut |virt, _, size, flags| {
                pages += 1;
                if copied(virt, size, flags) {
                    bytes += size.bytes();
                }
            },
        );
        let mut pending = 0;
        if let Some(lazy) = &live.demand.lazy {
            pending = lazy.pending_bytes();
            pages += lazy.left;
        }
        // Its files, sockets, handles and the rest are written into the
        // snapshot too, encoded: files as many bytes as the pages that hold
        // them, or more.
        let handles = match any_handles() {
            true => self.with_handles(|_, _, grants| grants.held_by(id).count()),
            false => 0,
        };
        bytes += pending + Snapshot::capture_room(&live.cell, pages, live.fs.sole(), handles);
        if live.fs.sole().has_sockets() {
            bytes += live.fs.sole().rhizo_cost(); // files of its own, to number them
        }
        if accel::any_session() && handles > 0 {
            bytes += accel::sessions_room(id);
        }
        let to_note = live.fs.sole().blocks_to_note();
        if let Some(most) = to_note {
            bytes += rhizo_fs::Uncounted::room(most);
        }
        // What its memory limit leaves is its own (design D4 of
        // `add-cell-hierarchy`): its snapshot stays charged to it. All set
        // aside at once, until it is written (design D1 of
        // `resume-files-once`); the frames of pending pages beside it.
        let limited = live.frames.is_limited();
        let left = limited.then(|| live.frames.left() * FRAME_SIZE);
        let aside = hold_own(bytes, left);
        if aside.is_none() || pending > 0 && !may_take(&live.frames, pending) {
            drop(aside);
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
        let on_disk = live.fs.sole().on_disk();
        // Counted while it is suspended only.
        let parked = if on_disk {
            live.fs.sole().parked_cost()
        } else {
            0
        };
        if on_disk && !volumes::may_park(&live) {
            self.requeue(live, wake);
            return None;
        }
        sync_fp(&mut live, true);
        if live.frames.is_family() && !copy::own_tables(live.cell.root, &live.frames) {
            self.requeue(live, wake);
            return None;
        }
        // Its handles first, while its sockets still hold their endpoints
        // (format versions 12 and 13, design D13 of `add-cell-hierarchy`).
        let mut handles = match any_handles() {
            true => self.handles_of(id, live.fs.sole()),
            false => rhizo_snapshot::Handles::default(),
        };
        // Its model sessions, their KV mapped for the capture (design D10
        // of `add-accelerators`); its tables are freed with it below.
        if accel::any_session() && !handles.handles.is_empty() {
            // It waits for the network, whose work asks for its own.
            handles.sessions = memory::beside(|| self.save_sessions(id, &live));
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
        let (files, sockets) = export_sockets(live.fs.sole(), id);
        let uncounted = to_note.map(|most| live.fs.sole().uncounted_data(most));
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
                pages,
            )
        });
        self.record_tree(&mut snapshot, id);
        cpu::record(&mut snapshot, live.cell.cpu);
        self.pause_deadline(id);
        // Nobody waits for a lock of a cell that may never come back: the
        // descriptors that held one were captured as failed.
        if live.fs.sole().locks_volumes() {
            without_locks(&mut live, |fs| fs.lose_locks(None));
        }
        if on_disk {
            volumes::park(id, live.fs.sole_mut());
        }
        // Files never changed: its resume shares them again without
        // comparing their bytes.
        snapshot.mark_files(files.shares_with(&no_files()));
        // The snapshot stays a member of the cell's family with the pages it
        // refers to, whose count its record keeps; the cell gives back what
        // it maps as it ends (design D6 of `count-inherited-memory`).
        let mut mapped = None;
        if live.frames.is_family()
            && let Some((held, rest)) = live.frames.suspend(snapshot.counts(is_kept))
        {
            snapshot.count_by(held);
            mapped = Some(rest);
        }
        let (used, limit) = (live.frames.used(), live.frames.limit());
        let queues = live.frames.queues();
        let heap = (live.frames.heap())
            .saturating_sub(parked + live.fs.sole().own_bytes() + live.fs.sole().lent());
        let noted = uncounted.is_some();
        // At most this many tables; of its pages, only a family tells.
        let most = 1 + 3 * snapshot.pages() as u64;
        let first = match mapped.is_some() {
            true => (used, most.min(used)),
            false => (heap.div_ceil(FRAME_SIZE), most),
        };
        self.suspended.push(Suspended {
            id,
            cpu_ns: live.cell.cpu_ns,
            frames: used,
            first,
            // Its tables are counted as they come back, and what it copied
            // while others held the old ones is all its own then.
            heap,
            queues,
            uncounted,
            sockets: live.fs.sole().sockets_held(),
            crew: live.rare.crew.take(),
            resized: false,
        });
        // What its limit leaves stays set aside for it (design D4).
        if limit < Quota::NONE.frames() {
            let mut meter = core::mem::replace(&mut live.frames, Meter::new(0, u64::MAX));
            // The snapshot has file data of its own; what it shared goes as
            // the cell ends.
            meter.hand_files(&mut live.frames);
            // Its tables' frames too, also past the limit.
            meter.expect(tables_of(&snapshot), 0);
            self.held_aside.push((id, meter));
        }
        if let Some(mut mapped) = mapped {
            live.frames.hand_files(&mut mapped);
            live.frames = mapped;
        }
        // What the snapshot took is the cell's own until its end gives back
        // what it held (`memory::settle_aside`): its files with the rest.
        drop(files);
        self.end(live, Ending::Suspended);
        drop(aside);
        if noted {
            self.count_note(id);
        }
        Some(snapshot)
    }
}
