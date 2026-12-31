//! The processes of a crew (change `add-cell-processes`, designs D1, D3 and
//! D8): the records its cells share, the processes their calls ask for,
//! which the boot CPU makes between slices as it answers requests (module
//! [`asks`](super::asks)), and what is done as one ends.

use super::asks::{EAGAIN, ENOMEM};
use super::*;
use alloc::sync::Arc;
use rhizo_abi::Fork;
pub(super) use rhizo_cell::procs::LEAD;
use rhizo_cell::procs::{self, How, Refused};
use rhizo_cell::signals::{SIGKILL, SIGSEGV};

/// What the cells of a crew share beside its account and files. Nothing else
/// is locked while either is, but the heap.
#[derive(Debug)]
pub(super) struct Crew {
    records: Global<procs::Crew>,
    /// What any of its processes printed, in the order it did, once the lead
    /// made one, if the lead's output is captured. It is the lead's.
    output: Global<Option<Captured>>,
}

impl Crew {
    /// The records of cell `cell`, which may have processes and has none.
    pub(super) fn new(cell: u32) -> Option<Arc<Self>> {
        let crew = procs::Crew::new(cell).ok()?;
        Some(Arc::new(Self {
            records: Global::new(crew),
            output: Global::new(None),
        }))
    }

    /// The cell of its lead.
    #[cold]
    #[inline(never)]
    pub(super) fn lead(&self) -> u32 {
        self.with(|c| c.get(LEAD).map_or(0, |p| p.cell))
    }

    /// The number of the parent of the process that is cell `cell`; the
    /// lead's is 0.
    pub(super) fn parent_of(&self, cell: u32) -> u32 {
        self.with(|c| c.of_cell(cell).map_or(0, |p| p.parent))
    }

    /// The process that is cell `cell` ended.
    pub(super) fn ended(&self, cell: u32, ending: Ending, cpu_ns: u64) {
        let how = match ending {
            Ending::Exit(status) => How::Exited(status),
            Ending::Signal(signal) => How::Signaled(signal as u8),
            Ending::Fault => How::Signaled(SIGSEGV),
            Ending::Killed | Ending::OutOfCpu => How::Signaled(SIGKILL),
            Ending::Suspended => return, // it is there still
        };
        self.with(|c| {
            let id = c.of_cell(cell).map(|p| p.id);
            if let Some(id) = id.filter(|&id| id != LEAD) {
                // Nobody waits for it yet (task 6.2).
                let _ = c.end(id, procs::End { how, cpu_ns }, |_| false);
            }
        });
    }

    pub(super) fn with<R>(&self, f: impl FnOnce(&mut procs::Crew) -> R) -> R {
        self.records.with(f)
    }

    /// `f` on the captured output of its processes, if it is with them.
    pub(super) fn on_output<R>(&self, f: impl FnOnce(&mut Captured) -> R) -> Option<R> {
        self.output.with(|out| out.as_mut().map(f))
    }
}

/// What a cell seldom needs, behind the one pointer its calls get.
#[derive(Debug, Default)]
pub(super) struct Rare {
    /// Its generator: none until it first asks for random bytes, never in a
    /// snapshot, and never shared with a fork (design D2 of
    /// `add-crypto-random`).
    pub(super) random: Option<Generator>,
    /// Of a cell that may have processes, and of each process.
    pub(super) crew: Option<Arc<Crew>>,
}

/// A process that thread `tid` of cell `cell` asked for.
struct Asked {
    cell: u32,
    /// Of whose crew it is, by its records.
    crew: usize,
    tid: u32,
    fork: Fork,
}

/// What is asked for, in order, and the crew served last.
struct Queue {
    all: Vec<Asked>,
    last: usize,
}

/// One at most for each thread that waits. A cell that ends or is suspended
/// leaves its own, which name no cell by then. The lock is a leaf.
static ASKED_FOR: Global<Queue> = Global::new(Queue {
    all: Vec::new(),
    last: 0,
});

/// Whether there is any: a look at requests takes no lock for them else.
static ANY: AtomicBool = AtomicBool::new(false);

/// Thread `tid` of cell `cell`, of `crew`, asks for `fork`; `false` without
/// memory for that.
#[cold]
#[inline(never)]
pub(super) fn ask(crew: &Arc<Crew>, cell: u32, tid: u32, fork: Fork) -> bool {
    let crew = Arc::as_ptr(crew) as usize;
    let filed = ASKED_FOR.with(|q| {
        let room = q.all.try_reserve(1).is_ok();
        if room {
            q.all.push(Asked {
                cell,
                crew,
                tid,
                fork,
            });
            ANY.store(true, Ordering::Release);
        }
        room
    });
    if filed {
        asked();
    }
    filed
}

/// Whether a process is asked for.
#[inline(always)]
pub(super) fn any_asked() -> bool {
    ANY.load(Ordering::Acquire)
}

/// The next one: of each crew in turn, so that none waits for all that
/// another's threads ask for.
fn next_asked() -> Option<Asked> {
    ASKED_FOR.with(|q| {
        let after = q.last.wrapping_add(1);
        let next = (0..q.all.len()).min_by_key(|&i| q.all[i].crew.wrapping_sub(after));
        let next = next.map(|i| q.all.remove(i));
        if let Some(asked) = &next {
            q.last = asked.crew;
        }
        ANY.store(!q.all.is_empty(), Ordering::Release);
        next
    })
}

/// [`wake_others`] after a change of the files of `live` by the host.
pub(super) fn wake_crew(live: &mut Live) {
    if let CellFiles::Crew(files) = &mut live.fs {
        wake_others(files, live.rare.crew.as_ref());
    }
}

/// After a call that had `files`, of `crew`: the processes that wait for what
/// it changed there make their calls again.
pub(super) fn wake_others(files: &mut CrewFiles, crew: Option<&Arc<Crew>>) {
    loop {
        let some = files.take_woken();
        for number in some.into_iter().take_while(|&n| n != 0) {
            let cell = crew.and_then(|c| c.with(|c| c.get(number).map(|p| p.cell)));
            if let Some(cell) = cell {
                lock_freed(cell);
            }
        }
        if some[some.len() - 1] == 0 {
            return;
        }
    }
}

/// Lets the threads of `live`, woken for its files, look again if they wait
/// for another process's turn: such a call waits as one for a disk does.
#[cold]
#[inline(never)]
pub(super) fn turn_ended(live: &mut Live) {
    if let CellFiles::Crew(_) = live.fs {
        live.disk_answered();
    }
}

/// Whether a thread of `live`, of which none can run, waits for what another
/// process may end.
pub(super) fn waits_for_turn(live: &Live) -> bool {
    let turn = |t: &rhizo_cell::threads::Thread| t.wait == Wait::Volume;
    matches!(live.fs, CellFiles::Crew(_)) && live.cell.threads.iter().any(turn)
}

/// Has `live`, a process that ends, leave the files of its crew: it closes its
/// own, and what is left is its alone if it was the last, or nothing.
#[cold]
#[inline(never)]
pub(super) fn leave_crew(live: &mut Live) {
    changes::count_names(live, |l| {
        if let CellFiles::Crew(files) = &mut l.fs {
            files.close_all();
        }
    });
    let released = live.fs.on(|t| t.take_released());
    if !released.is_empty() {
        with_net_noted(|net| released.into_iter().for_each(|h| net.release(h)));
    }
    wake_crew(live);
    let files = core::mem::replace(&mut live.fs, CellFiles::One(no_files()));
    if let CellFiles::Crew(files) = files
        && let Some(last) = files.leave()
    {
        live.fs = CellFiles::One(last);
    }
}

impl Live {
    /// `f` on what the cell printed that nobody took yet, if it is captured:
    /// a lead's with what its processes printed.
    pub(super) fn on_output<R>(&mut self, f: impl FnOnce(&mut Captured) -> R) -> Option<R> {
        match &mut self.output {
            Some(output) => Some(f(output)),
            None => self.crew_output(f),
        }
    }

    #[cold]
    #[inline(never)]
    pub(super) fn crew_output<R>(&self, f: impl FnOnce(&mut Captured) -> R) -> Option<R> {
        let crew = self.rare.crew.as_ref();
        crew.filter(|_| self.cell.pid == LEAD)?.on_output(f)
    }
}

impl Host {
    /// Makes the process asked for next, if one is; returns the cell that
    /// asked and when it was answered, if it was. That is the asker's CPU
    /// time, as any request's is (design D1 of `count-answers`).
    pub(super) fn serve_fork(&mut self) -> Option<(u32, u64)> {
        let asked = next_asked()?;
        let (answered, now) = self.costing(asked.cell, |h| h.answer_fork(&asked));
        answered.map(|()| (asked.cell, now))
    }

    /// Answers `asked`, unless its thread does not wait for that any more.
    fn answer_fork(&mut self, asked: &Asked) -> Option<()> {
        // One that ended or was suspended meanwhile asks again if it is back.
        let (mut parent, wake) = self.take_cell(asked.cell)?;
        let waits = |t: &rhizo_cell::threads::Thread| t.tid == asked.tid && t.wait == Wait::Reply;
        if !parent.cell.threads.iter().any(waits) {
            self.requeue(parent, wake);
            return None;
        }
        let made = self.process_of(&mut parent, asked);
        let result = match &made {
            Ok((_, number)) => i64::from(*number),
            Err(e) => -i64::from(*e),
        };
        parent.abi.replied(&mut parent.cell, asked.tid, result);
        if let Ok((_, number)) = made {
            put(&mut parent, asked.fork.parent_tid, number);
        }
        self.requeue(parent, None);
        if let Ok((child, _)) = made {
            self.admit(|s| file(s, None, child));
        }
        Some(())
    }

    /// The process that `parent`, out of the scheduler, asked for, in the
    /// tree and the records of its crew and not yet run, with its number; or
    /// the error number that refuses it, and nothing changed.
    fn process_of(&mut self, parent: &mut Live, asked: &Asked) -> Result<(Box<Live>, u32), u16> {
        let by = parent.cell.id;
        let crew = parent.rare.crew.clone().ok_or(ENOMEM)?;
        // Never beside pages that no account counts yet.
        let pt = PageTable::<Format>::from_root(parent.cell.root);
        if let Some(lazy) = parent.demand.lazy.as_mut()
            && !lazy.finish(&pt, &parent.frames)
        {
            return Err(ENOMEM);
        }
        parent.demand.lazy = None;
        if !snapshot::may_copy(&parent.cell) {
            return Err(ENOMEM);
        }
        sync_fp(parent, false);
        start_crew(parent)?;
        if let Some(output) = parent.output.take() {
            crew.output.with(|o| *o = Some(output));
        }
        let made = self.taking_id(by, |h| {
            let id = new_id().ok_or(EAGAIN)?;
            h.enter_process(id, by, &crew)?;
            let made = h.copy_as_process(parent, id, &crew, asked);
            if made.is_err() {
                h.leave_process(id);
            }
            made
        });
        // The parent lost write access to everything it shares.
        user::flush_user(parent.cell.root, parent.tag);
        parent.clean = flushed_by_kernel_on(crate::arch::cpu::index());
        #[cfg(feature = "ktest")]
        held_by(crate::arch::cpu::index(), parent.tag, by);
        parent.shares = true;
        made.unwrap_or(Err(EAGAIN))
    }

    /// Process `id` in the copy of `parent` that was `asked` for: its number,
    /// files and memory, in that order.
    fn copy_as_process(
        &mut self,
        parent: &mut Live,
        id: u32,
        crew: &Arc<Crew>,
        asked: &Asked,
    ) -> Result<(Box<Live>, u32), u16> {
        let fork = &asked.fork;
        let lead = self.tree.get().party(id);
        let room = self.tree.get().get(lead);
        let room = room.map_or(0, |n| n.limits().cells as usize);
        let number = crew.with(|c| {
            let number = c.of_cell(parent.cell.id).ok_or(Refused::NoProcess)?.id;
            c.fork(number, id, fork.exit_signal, room)
        });
        let number = number.map_err(|e| match e {
            Refused::NoMemory => ENOMEM,
            _ => EAGAIN,
        })?;
        let copied = self.copied_as(parent, id, number, fork, asked.tid);
        match copied {
            Some(mut child) => {
                child.rare.crew = Some(crew.clone());
                put(&mut child, fork.child_tid, number);
                Ok((child, number))
            }
            None => {
                crew.with(|c| c.unmake(number));
                Err(ENOMEM)
            }
        }
    }

    /// The copy itself, as `number`; `None` past the crew's memory.
    fn copied_as(
        &mut self,
        parent: &mut Live,
        id: u32,
        number: u32,
        fork: &Fork,
        tid: u32,
    ) -> Option<Box<Live>> {
        let meter = parent.frames.process()?;
        let pt = PageTable::<Format>::from_root(parent.cell.root);
        let root = sharing(true, || {
            pt.fork_lower_half(&mut DirectMap, &mut cell_frames(&meter))
        });
        let root = root.ok()?.root();
        let undone = || {
            sharing(true, || {
                space::destroy(
                    PageTable::<Format>::from_root(root),
                    &mut DirectMap,
                    &mut cell_frames(&meter),
                );
            });
            None
        };
        let CellFiles::Crew(files) = &mut parent.fs else {
            unreachable!("made a crew's");
        };
        let Ok(files) = files.fork(number) else {
            return undone();
        };
        let mut cell = parent.cell.clone();
        (cell.id, cell.root, cell.cpu_ns) = (id, root, 0);
        cell.generation += 1;
        let files = Box::new(files);
        let files = || CellFiles::Crew(files);
        let mut child = self.live_of(cell, false, parent.echo, files, || meter);
        child.shares = true;
        child.demand.wx = parent.demand.wx.clone();
        let started = parent.abi.starts_as(&mut child.cell, tid, number, fork);
        debug_assert!(started, "its thread waits");
        if let Some(s) = child.cell.signals.as_deref() {
            child.frames.bring(s.bytes());
        }
        if !child.demand.wx.is_empty() && !snapshot::wipe_copy(&child) {
            drop(end(child, Ending::Killed));
            return None;
        }
        Some(child)
    }
}

/// Writes `number` at `at` in the memory of `live`, out of every CPU.
fn put(live: &mut Live, at: Option<u64>, number: u32) {
    if at.is_some() {
        let key = fp_key(live.cell.id, live.cell.threads.current().tid);
        signals::with_cell(live, None, key, |_, _, cx| {
            rhizo_abi::put_number(cx, at, number);
        });
    }
}

/// Makes the account and the files of `live`, a lead, those of a crew, if it
/// has none: `ENOMEM` without room for that, and it goes on as it was.
fn start_crew(live: &mut Live) -> Result<(), u16> {
    if live.frames.account().is_none() {
        if !live.frames.is_family() {
            let own = count_held(live.cell.root, None, live.shares);
            live.frames.start_family(&own);
        }
        if !live.frames.start_crew() {
            return Err(ENOMEM);
        }
    }
    if let CellFiles::One(_) = live.fs {
        // Its tables become its own first, counted.
        change(live, |_| Ok(())).map_err(|_| ENOMEM)?;
        live.fs.start_crew();
    }
    Ok(())
}
