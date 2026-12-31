//! What the host asks of one cell between runs: its output and input,
//! files, quota, wake-ups, and killing it.

use super::*;

impl Host {
    /// Page-table frames of the own half of live cell `id`.
    #[cfg_attr(
        not(feature = "bench-cell"),
        allow(dead_code, reason = "benchmark metric")
    )]
    pub fn table_frames(&mut self, id: u32) -> Option<usize> {
        self.with_live(id, |live| match live.parked {
            Some(_) => 0,
            None => PageTable::<Format>::from_root(live.cell.root).lower_half_tables(&DirectMap),
        })
    }

    /// Whether live cell `id` stopped in the middle of a call (design D2 of
    /// `bound-long-calls`), for the test that wants it to.
    #[cfg(feature = "ktest")]
    pub fn in_a_cut_call(&mut self, id: u32) -> bool {
        use rhizo_cell::threads::{Thread, Wait};
        let cut = |t: &Thread| t.done & Thread::CUT != 0 || t.wait == Wait::Cut;
        self.with_live(id, |live| live.cell.threads.iter().any(cut)) == Some(true)
    }

    /// What live cell `id` has printed so far (when captured).
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn output(&mut self, id: u32) -> Option<&[u8]> {
        // Copied out: other CPUs may run the cell once the lock is gone.
        let mut copy = core::mem::take(&mut self.peeked);
        let found = self.with_live(id, |live| {
            live.on_output(|o| {
                copy.clear();
                copy.extend_from_slice(&o.bytes);
            })
        });
        self.peeked = copy;
        found.flatten().map(|()| self.peeked.as_slice())
    }

    /// Takes what live cell `id` has printed since the last call (when
    /// captured): its capture starts empty again, so a cell that keeps
    /// printing is bounded per call, not for its whole life.
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn take_output(&mut self, id: u32) -> Option<Captured> {
        self.with_live(id, |live| live.on_output(core::mem::take))
            .flatten()
    }

    /// Pages of live cell `id` still waiting in its snapshot (lazy resume).
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn pending_pages(&mut self, id: u32) -> Option<usize> {
        self.with_live(id, |live| live.demand.lazy.as_ref().map_or(0, |l| l.left))
    }

    /// Whether live cell `id` sleeps: none of its threads can run, and one
    /// waits for a deadline, not for a descriptor (a host's safe point to
    /// suspend or freeze it, design D3 of `add-agent-workload`).
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell")),
        allow(dead_code, reason = "used by in-kernel tests and benchmarks")
    )]
    pub fn asleep(&mut self, id: u32) -> bool {
        // A cell a CPU runs is not asleep.
        self.locked(|s| {
            s.sched.find(id).is_some_and(|l| {
                let threads = &l.cell.threads;
                !threads.is_runnable() && !threads.waits_on_io() && threads.wake_at().is_some()
            })
        })
    }

    /// Whether live cell `id` waits for a volume's disk (tests and
    /// benchmarks). Not `waits` and then `asleep`: another CPU may run the
    /// cell between the two.
    #[cfg(any(feature = "ktest", feature = "bench-cell"))]
    pub fn waits_on_disk(&mut self, id: u32) -> bool {
        self.locked(|s| {
            s.sched.find(id).is_some_and(|l| {
                let threads = &l.cell.threads;
                let on_disk = |w: &Wait| matches!(w, Wait::Volume | Wait::Commit { .. });
                !threads.is_runnable() && threads.iter().any(|t| on_disk(&t.wait))
            })
        })
    }

    /// Whether live cell `id` waits: none of its threads can run.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell")),
        allow(dead_code, reason = "used by in-kernel tests and benchmarks")
    )]
    pub fn waits(&mut self, id: u32) -> bool {
        // A cell a CPU runs does not wait.
        self.locked(|s| {
            s.sched
                .find(id)
                .is_some_and(|l| !l.cell.threads.is_runnable())
        })
    }

    /// Creates or replaces file `path` with `data` in live cell `id`'s
    /// files, counted against its memory; returns whether it could (how a
    /// host hands a forked cell its part, design D3 of
    /// `add-agent-workload`).
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell")),
        allow(dead_code, reason = "used by in-kernel tests and benchmarks")
    )]
    pub fn write_file(&mut self, id: u32, path: &[u8], data: &[u8]) -> bool {
        let adds = |t: &Tables| Adds::Files(t.write_file_cost(path, data.len()));
        self.change_counted(id, adds, |l| l.fs.on(|t| t.write_file(path, data))) == Some(Ok(()))
    }

    /// Makes `path` a link to `target` in live cell `id`'s files.
    #[cfg(feature = "ktest")]
    pub fn make_link(&mut self, id: u32, target: &[u8], path: &[u8]) -> bool {
        let made = self.with_live(id, |l| {
            l.fs.on(|t| t.unasked(|t| t.symlink(target, None, path)))
        });
        made == Some(Ok(()))
    }

    /// The contents of file `path` in live cell `id`'s files, as the cell
    /// reads them (through its views); `None` if the cell is not live.
    #[cfg(feature = "ktest")]
    pub fn read_file(&mut self, id: u32, path: &[u8]) -> Option<rhizo_fs::Result<Vec<u8>>> {
        self.with_live(id, |l| {
            let flags = rhizo_fs::OpenFlags {
                read: true,
                ..rhizo_fs::OpenFlags::default()
            };
            let fd = l.fs.on(|t| t.unasked(|t| t.open(None, path, flags, 0)))?;
            let mut out = Vec::new();
            let mut buf = [0u8; 256];
            let read = loop {
                match l.fs.on(|t| t.read(fd, &mut buf, Some(out.len() as u64))) {
                    Ok(0) => break Ok(out),
                    Ok(n) => out.extend_from_slice(&buf[..n]),
                    Err(e) => break Err(e),
                }
            };
            l.fs.on(|t| t.close(fd))?;
            read
        })
    }

    /// Writes `data` into live cell `id`'s standard input from the host, or
    /// closes the host's end of it when `data` is `None` (spec
    /// `control-plane`, design D3 of `add-interactive-chat`), then wakes
    /// its threads waiting on descriptors: they make their calls again and
    /// find the bytes, or the end of file. `None` if the cell is not live.
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn input(&mut self, id: u32, data: Option<&[u8]>) -> Option<rhizo_fs::Result<()>> {
        let (mut live, _) = self.take_cell(id)?;
        let result = match data {
            // The bytes wait in the kernel heap, asked for as a cell's own
            // pipe writes: a memory limit has set them aside already.
            Some(data) => change(&mut live, |l| {
                l.fs.on(|t| {
                    if t.input_room().is_some_and(|room| data.len() <= room) {
                        t.make_input_room(data.len())?;
                    }
                    t.push_input(data)
                })
            }),
            None => change(&mut live, |l| l.fs.on(|t| t.close_input())),
        };
        // Whichever of its processes reads it.
        wake_crew(&mut live);
        // Filed back from outside the scheduler, its threads waiting on
        // descriptors make their calls again.
        self.admit(|s| file(s, None, live));
        Some(result)
    }

    /// Whether live cell `id` has printed something not taken yet and
    /// waits (none of its threads can run): the moment to send its output
    /// on (design D3 of `add-interactive-chat`).
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn has_output(&self, id: u32) -> bool {
        self.shared.with(|s| {
            s.sched.find(id).is_some_and(|l| {
                !l.cell.threads.is_runnable()
                    && match &l.output {
                        Some(o) => !o.bytes.is_empty(),
                        None => l.crew_output(|o| !o.bytes.is_empty()) == Some(true),
                    }
            })
        })
    }

    /// Ends the sleeps of live cell `id`'s threads and times out their timed
    /// waits, as an event from outside would (the benchmark host's stand-in
    /// for a user's message, design D1 of `add-reference-workloads`);
    /// returns whether the cell exists. A cell none of whose threads waits
    /// with a deadline yet (it is still on its way to its sleep) keeps the
    /// wake-up for its next one (design D5 of `add-socket-wait-queues`).
    #[cfg_attr(
        not(feature = "bench-cell"),
        allow(dead_code, reason = "used by the reference workloads")
    )]
    pub fn wake(&mut self, id: u32) -> bool {
        // Only its threads change: parked, it stays so, and gets its tables
        // back when it runs (`run_slice`), not here, where memory may be
        // short and the wake-up would be lost.
        let Some((mut live, _)) = self.take_to_end(id) else {
            return false;
        };
        live.host_wake = live.cell.threads.wake_at().is_none();
        live.expire_timers();
        self.admit(|s| file(s, None, live));
        true
    }

    /// Sets the quotas of live cell `id` (spec `isolation`); returns whether
    /// it exists. Memory, descriptors and sockets it holds already stay; it
    /// gets no more past the new limits.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn set_quota(&mut self, id: u32, quota: Quota) -> bool {
        let live = self
            .with_live(id, |live| live.cell.quota.files = quota.files)
            .is_some();
        live && self.set_limits_from(id, &quota, None)
    }

    /// [`set_quota`](Self::set_quota), and at most `cells` descendants
    /// (spec `cell-hierarchy`, budgets).
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn set_limits(&mut self, id: u32, quota: Quota, cells: u32) -> bool {
        self.set_quota(id, quota) && self.set_limits_from(id, &quota, Some(cells))
    }

    /// The frame live cell `id` maps at `addr`, if any: which frames cells
    /// share (design D21 of `add-cell-hierarchy`).
    #[cfg(feature = "ktest")]
    pub fn frame_of(&mut self, id: u32, addr: u64) -> Option<u64> {
        self.with_live(id, |live| {
            park::unpark_to_look(live).then_some(())?;
            let pt = PageTable::<Format>::from_root(live.cell.root);
            pt.translate(&DirectMap, addr)
                .map(|t| t.phys & !(FRAME_SIZE - 1))
        })?
    }

    /// Gives cell `id` back `bytes` of kernel memory counted for it, live or
    /// suspended.
    pub(super) fn credit(&mut self, id: u32, bytes: u64) {
        if self.with_live(id, |l| l.frames.credit(bytes)).is_some() {
            return;
        }
        if let Some(at) = self.suspended.iter().position(|s| s.id == id) {
            self.recount(at, self.suspended[at].heap.saturating_sub(bytes));
        }
    }

    /// The cell `suspended[at]` is counted `heap` bytes of kernel memory from
    /// now on.
    pub(super) fn recount(&mut self, at: usize, heap: u64) {
        let s = &mut self.suspended[at];
        let id = s.id;
        s.frames = s.frames - s.heap.div_ceil(FRAME_SIZE) + heap.div_ceil(FRAME_SIZE);
        s.heap = heap;
        if let Some((_, aside)) = self.held_aside.iter().find(|h| h.0 == id) {
            aside.set_used(s.frames);
        }
    }

    /// Bytes of kernel memory counted for live cell `id` besides frames.
    #[cfg(feature = "ktest")]
    pub fn charged_heap(&mut self, id: u32) -> Option<u64> {
        self.with_live(id, |live| live.frames.heap())
    }

    /// Of the frames counted for suspended cell `id`, those for the note of
    /// what its files did not count, and what its limit sets aside besides.
    #[cfg(feature = "ktest")]
    pub fn noted_and_aside(&self, id: u32) -> Option<(u64, u64)> {
        let s = self.suspended.iter().find(|s| s.id == id)?;
        let without = (s.heap - s.note()).div_ceil(FRAME_SIZE);
        Some((s.heap.div_ceil(FRAME_SIZE) - without, self.aside(id)))
    }

    /// What is set aside for the file blocks live cell `id` shares: which
    /// pot, and the frames in it.
    #[cfg(feature = "ktest")]
    pub fn file_pot(&mut self, id: u32) -> Option<(usize, u64)> {
        self.with_live(id, |live| live.frames.file_pot()).flatten()
    }

    /// Bytes of its files' tables and names that live cell `id` does not
    /// count: its first changes would.
    #[cfg(feature = "ktest")]
    pub fn uncounted_files(&mut self, id: u32) -> Option<u64> {
        self.with_live(id, |live| {
            live.fs.sole().own_cost().1 + live.fs.sole().uncounted()
        })
    }

    /// Frames counted against the memory quota of live cell `id`.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn charged_frames(&mut self, id: u32) -> Option<u64> {
        let live = self.with_live(id, |live| live.frames.used());
        let suspended = || self.suspended.iter().find(|s| s.id == id);
        live.or_else(|| suspended().map(|s| s.frames))
    }

    /// Frames the snapshot live cell `id` is resumed from still holds for it,
    /// if it has a limit: in use, and not charged yet.
    #[cfg(feature = "ktest")]
    pub fn frames_to_come(&mut self, id: u32) -> u64 {
        self.with_live(id, |live| live.frames.there()).unwrap_or(0)
    }

    /// Frames live cell `id` alone holds that are not the host's, page tables
    /// included, and in a family of forks one more for each 2 MiB page: what
    /// its meter counts besides kernel memory.
    #[cfg(feature = "ktest")]
    pub fn held_frames(&mut self, id: u32) -> Option<u64> {
        self.with_live(id, |live| {
            let (mut held, family) = (0, live.frames.is_family());
            let mut see = |_: &mut KernelFrames, phys, size: PageSize, shared| {
                held += match (shared || is_kept(phys), family) {
                    (true, _) => 0,
                    (false, true) => rhizo_cell::quota::count(size),
                    (false, false) => size.bytes() / FRAME_SIZE,
                };
            };
            PageTable::<Format>::from_root(live.cell.root).for_each_held(
                &DirectMap,
                &mut KernelFrames,
                &mut see,
            );
            held
        })
    }

    /// Frames live cell `id` counts: those charged and those its pages not
    /// restored yet will take.
    #[cfg(feature = "ktest")]
    pub fn counted_frames(&mut self, id: u32) -> Option<u64> {
        self.with_live(id, |live| live.frames.counted())
    }

    /// The pot of live cell `id`'s family of forks ([`Meter::pot`]).
    #[cfg(feature = "ktest")]
    pub fn pot(&mut self, id: u32) -> Option<(usize, i64)> {
        self.with_live(id, |live| live.frames.pot()).flatten()
    }

    /// Whether a cell ended on another CPU and the host has not looked yet.
    #[cfg(feature = "ktest")]
    pub fn end_waits(&self) -> bool {
        self.shared.with(|s| !s.ended.is_empty())
    }

    /// In a run's stop condition: leaves the earliest deadline of the
    /// sleeping cells to the boot CPU, which holds a timer for it
    /// (`own_timer`, as after its own wait) or none does (as after its last
    /// slice), while the others idle, none of them with its hardware timer
    /// on. Returns whether it is so: not while another CPU works, no cell
    /// sleeps, or one of them wakes meanwhile.
    #[cfg(feature = "ktest")]
    pub fn leave_sleeper_to_boot(&self, own_timer: bool) -> bool {
        let others = (1 << crate::smp::count()) - 2;
        // The others look again with the deadline covered, and turn the
        // timers off that they had: such a timer would wake the cell for the
        // boot CPU.
        let left = self.others
            && self.shared.with(|s| {
                let next = s.sched.next_wake();
                if next.is_none() || s.idle & others != others {
                    return false;
                }
                s.timer = IdleTimer::new();
                s.timer.idle(0, next);
                s.idle &= !others;
                true
            });
        if !left {
            return false;
        }
        wake_cpus(others);
        let t0 = now_ns();
        while now_ns() - t0 < 1_000_000_000 {
            let idle = self.shared.with(|s| {
                // One that took a cell comes back to it, or files it first.
                let idle = s.idle & others == others;
                let kept = s.timer.armed().is_some_and(|(cpu, _)| cpu == 0);
                let sleeps = s.sched.next_wake().is_some();
                if idle && !own_timer {
                    s.timer.leave(0);
                }
                idle.then_some(kept && sleeps)
            });
            if let Some(left) = idle {
                return left;
            }
            core::hint::spin_loop();
        }
        false
    }

    /// Ends live cell `id` if it exists; returns whether it did.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn kill(&mut self, id: u32) -> bool {
        match self.take_to_end(id) {
            Some((live, _)) => {
                self.end(live, Ending::Killed);
                true
            }
            None => false,
        }
    }

    /// How cell `id` ended, if it has.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell")),
        allow(dead_code, reason = "used by in-kernel tests and benchmarks")
    )]
    pub fn finished(&self, id: u32) -> Option<&Finished> {
        self.finished.iter().find(|f| f.id == id)
    }

    /// Whether a cell ended (or was suspended) since the records were last
    /// taken.
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn has_finished(&self) -> bool {
        !self.finished.is_empty()
    }

    /// Takes the record of every cell that ended so far.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell")),
        allow(
            dead_code,
            reason = "used by in-kernel tests and the reference workloads"
        )
    )]
    pub fn take_finished(&mut self) -> Vec<Finished> {
        self.settle(); // an end told of has given its budget back
        core::mem::take(&mut self.finished)
    }

    /// Number of live cells waiting on descriptors.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn waiting(&self) -> usize {
        self.shared.with(|s| s.sched.waiting())
    }

    /// Number of live cells.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn live(&self) -> usize {
        self.shared.with(|s| s.live())
    }
}
