//! Volumes in the host (designs D2, D5, D6 and D7 of `add-volumes`): the
//! store on the VM's disk, the volumes made in it, and those attached, each
//! with the memory set aside for it.
//!
//! One request of the host is under way at a time. It waits for the disk
//! without a CPU: each time the boot CPU's poll finds an answer it takes one
//! bounded step and sends the next read or write. What a request holds goes
//! back when it is dropped, wherever it had come to.
//!
//! An attached volume lists the requests it wants ([`Volume::next`]). The
//! CPU of a cell whose call waits sends those of its volumes at once, the
//! boot CPU's poll the rest: it takes the answers, wakes the cells that
//! hold the volume, and commits changes nobody waits for. A volume is
//! attached by its first grant and detached after its last, once its
//! changes are durable or its disk failed.
//!
//! Lock order: a cell's or the host's lock, the disk's, [`STORE`], a
//! volume's. Nothing is sent to the disk with [`STORE`] taken. [`PARKED`]
//! is held with no other.

use super::*;
use crate::disk;
use alloc::string::String;
use alloc::sync::Arc;
use rhizo_cell::threads::Wait;
use rhizo_fs::store::attach::{Attach, Last, TableError};
use rhizo_fs::store::format::{Entry, Refused, Shape, TABLE, Table};
use rhizo_fs::store::{Growth, Op, Steps, Turns};
use rhizo_fs::{Fs, Lock, Parked, Tables, Volume};
use rhizo_snapshot::{HandleKind, Handles};
use rhizo_virtio::blk::{self, BLOCK, Done};

/// Why a request on volumes failed. The store is then as it was, unless
/// the disk failed while the table was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeError {
    /// The VM has no disk that can flush.
    NoDisk,
    /// The disk failed a read or a write, or stopped answering.
    Disk,
    /// Another request is under way, or was abandoned and the disk has not
    /// answered it.
    Busy,
    /// What the disk holds is refused.
    Refused(Refused),
    Table(TableError),
    /// The volume is attached already, or, to detach it, is not.
    Attached(bool),
    /// The bytes the volume needs, and those left for volumes.
    NoMemory {
        needs: u64,
        left: u64,
    },
    /// The grant was refused.
    Grant(rhizo_cap::Error),
    /// A loaded cell recorded no volume under the label.
    Unrecorded,
    /// It is not the volume recorded.
    Other,
    /// Its last durable commit is `last`, before the one recorded.
    Older {
        recorded: u64,
        last: u64,
    },
}

/// The volume attached as `name`, for the cells loaded from bytes that
/// recorded one under `label` (`rhizo load --bind-volume`, design D8 of
/// `add-volumes`), with the rights recorded, or `read` alone without
/// `write`.
pub struct VolumeBind {
    pub label: Vec<u8>,
    pub name: Vec<u8>,
    pub write: bool,
}

/// What the host binds to the labels that cells loaded from bytes recorded,
/// and what came of it.
#[derive(Default)]
pub struct Binds<'a> {
    pub accels: &'a [super::accel::AccelBind],
    /// An accelerator handle refused, if one is: the cell has none of them,
    /// and its sessions read as closed.
    pub accel_refused: Option<rhizo_cap::Error>,
    pub volumes: &'a [VolumeBind],
    /// The label of a volume refused, if one is, and why: nothing is loaded.
    pub volume_refused: Option<(Vec<u8>, VolumeError)>,
    /// The names of the volumes that changed after the commit recorded.
    pub newer: Vec<Vec<u8>>,
    /// The cell is a member of a bundle: the senders of its signals keep the
    /// numbers they had until all members have theirs (design D11 of
    /// `add-signals`).
    pub bundle: bool,
}

/// Frames set aside for a volume, less those it holds by now, until this is
/// dropped.
struct Aside {
    frames: u64,
    kept: u64,
}

impl Aside {
    /// Sets `needs` bytes aside if cells can spare them, within a quarter
    /// of the memory they share for all volumes, of which `others` frames
    /// are taken.
    fn take(needs: u64, others: u64) -> Result<Self, VolumeError> {
        let frames = needs.div_ceil(FRAME_SIZE);
        let left = (memory::shared_frames() / 4).saturating_sub(others);
        if frames > left || !image::admit(needs) {
            let left = left.min(memory::free_for_cells()) * FRAME_SIZE;
            return Err(VolumeError::NoMemory { needs, left });
        }
        Ok(Self {
            frames,
            kept: frames,
        })
    }

    /// The volume holds `bytes` of it now.
    fn used(&mut self, bytes: u64) {
        let kept = self.frames.saturating_sub(bytes.div_ceil(FRAME_SIZE));
        memory::RESERVE.shift(self.kept, kept);
        self.kept = kept;
    }
}

impl Drop for Aside {
    fn drop(&mut self) {
        memory::RESERVE.release(self.kept);
    }
}

/// The lock of a volume on disk. After each call on the volume it takes
/// what the volume holds now out of what is set aside for it: its cache
/// grows as cells read and write, on any CPU, and no byte counts twice. It
/// also says whether the volume wants the disk ([`Attached::wants`]), and
/// takes what was set aside for it to grow ([`Attached::more`]).
struct Spin(Global<(Tables, Aside)>, Arc<AtomicBool>, Arc<AtomicU64>);

impl Lock for Spin {
    fn with(&self, f: &mut dyn FnMut(&mut Tables)) {
        self.0.with(|(t, aside)| {
            f(t);
            if self.2.load(Ordering::Relaxed) != 0 {
                let more = self.2.swap(0, Ordering::Relaxed);
                aside.frames += more;
                aside.kept += more;
            }
            aside.used(t.held());
            if t.wants_disk() {
                self.1.store(true, Ordering::Relaxed);
                disk::look();
            }
        });
    }

    fn freed(&self, cell: u32) {
        lock_freed(cell);
    }
}

struct Attached {
    /// Names it in the requests at the disk; never reused.
    number: u32,
    name: Vec<u8>,
    /// Its identity in the store.
    id: [u8; 16],
    volume: Volume,
    /// Frames set aside for it.
    frames: u64,
    /// Those of them that its lock has not taken yet.
    more: Arc<AtomicU64>,
    /// Its live view, while cells hold it.
    view: Option<u32>,
    /// Whether a call on it left something to ask for since the boot CPU
    /// last asked: its poll passes over the rest.
    wants: Arc<AtomicBool>,
    /// When it is to be asked whatever its cells do, in ms.
    due: Option<u64>,
    /// How often the boot CPU asked it (tests).
    #[cfg(feature = "ktest")]
    asked: u64,
    /// Requests it gave that the disk has not answered, or that are being
    /// asked for or sent. It stays until there are none.
    out: usize,
    /// Whether cells have not been woken since an answer.
    answered: bool,
    /// Whether the console was told that it failed.
    failed: bool,
    /// It is detached once this commit is durable, or its disk failed.
    leaving: Option<u64>,
}

/// Whom to grant a volume once it is attached.
struct Receiver {
    name: Vec<u8>,
    cell: u32,
    at: Vec<u8>,
    write: bool,
    label: Vec<u8>,
}

/// What was asked for.
enum Goal {
    /// Of `shape`, to grow to `most` blocks ([`Table::room`]).
    Create {
        name: Vec<u8>,
        shape: Shape,
        most: Option<u32>,
    },
    Attach {
        name: Vec<u8>,
    },
    /// To hold so many blocks and files, or what it holds now.
    Grow {
        name: Vec<u8>,
        blocks: Option<u32>,
        files: Option<u32>,
    },
    #[cfg(feature = "control")]
    Remove {
        name: Vec<u8>,
    },
    /// Only the store's table.
    #[cfg(feature = "control")]
    List,
}

/// What is ready for an attached volume to grow, before the table is written:
/// after it, nothing can fail (design D3 of `grow-volumes`).
struct Grows {
    number: u32,
    aside: Aside,
    growth: Growth,
}

impl Grows {
    /// The table is durable: the volume takes its new limits, unless it was
    /// detached meanwhile.
    fn take(self) {
        let frames = self.aside.frames;
        let volume = change(self.number, |a| {
            a.frames += frames;
            a.more.store(frames, Ordering::Relaxed);
            a.volume.clone()
        });
        if let Some(volume) = volume {
            core::mem::forget(self.aside); // it is the volume's
            #[cfg(feature = "bench-cell")]
            let from = super::bench::bench_clock();
            let grew = volume.grow(self.growth);
            #[cfg(feature = "bench-cell")]
            GREW_IN.store(super::bench::bench_clock() - from, Ordering::Relaxed);
            debug_assert!(grew, "made for this volume");
        }
    }
}

/// How long the last growth had its volume's lock, the old bitmaps freed
/// after it included, on the benchmarks' clock.
#[cfg(feature = "bench-cell")]
pub(super) static GREW_IN: AtomicU64 = AtomicU64::new(0);

/// What follows once the table is written.
enum Then {
    Nothing,
    Plan(Goal),
    Grow(Grows),
}

/// What is done for it, one request of the disk after another.
enum Work {
    /// Reading the store's table.
    Open(Goal),
    /// Writing `ops`, after which `table` is the store's, and then `then`.
    Write {
        ops: Steps,
        table: Table,
        then: Then,
    },
    Attach {
        name: Vec<u8>,
        id: [u8; 16],
        attach: Box<Attach>,
        aside: Aside,
    },
}

struct Store {
    /// The volume table, once read.
    table: Option<Table>,
    attached: Vec<Attached>,
    /// The number the next one takes.
    next: u32,
    /// The requests of volumes that the disk had no room for: no other goes
    /// before them, whatever cells call meanwhile.
    waiting: Turns,
    /// The one the poll asks first for more, after the last one that had to
    /// wait.
    first: usize,
    /// The first volumes that waited to be served, and how many were
    /// ([`volumes_served`]).
    #[cfg(feature = "ktest")]
    served: ([u32; 8], usize),
    /// The last commits of volumes detached after they failed.
    lost: Vec<([u8; 16], Last)>,
    /// Who the attach under way is for.
    receiver: Option<Receiver>,
    work: Option<Work>,
    /// The blocks the request at the disk reads, until it is answered. One
    /// whose work was abandoned is waited for all the same: no later write
    /// may pass it.
    sent: Option<usize>,
    /// Its answer: what it read, or `None` if it failed.
    answer: Option<Option<Vec<u8>>>,
    /// The request to send again, as the disk had no room for it.
    unsent: Option<Op>,
    result: Option<Result<Option<u32>, VolumeError>>,
}

static STORE: Global<Store> = Global::new(Store {
    table: None,
    attached: Vec::new(),
    next: 1,
    waiting: Turns::new(),
    first: 0,
    #[cfg(feature = "ktest")]
    served: ([0; 8], 0),
    lost: Vec::new(),
    receiver: None,
    work: None,
    sent: None,
    answer: None,
    unsent: None,
    result: None,
});

/// Whether something a request on volumes may wait for came: a step of one
/// ended, a volume's request was answered, or a volume was detached.
static NEWS: AtomicBool = AtomicBool::new(false);

/// If `done` is a flush that failed: fails the volumes, and the write of the
/// store's table under way, of which something is not durable yet. The host
/// may have told this flush, and no other, that their blocks were lost
/// (change `fail-with-the-disk`).
fn look_at_flush(done: &Done<'_, DirectMap>) {
    if done.ok || !done.flush {
        return;
    }
    STORE.with(|s| {
        for a in &mut s.attached {
            a.answered |= a.volume.flush_failed();
        }
        if let Some(Work::Write { ops, .. }) = &mut s.work {
            ops.flush_failed();
        }
    });
}

/// Takes the disk's answer to the host's request.
fn answered(done: &Done<'_, DirectMap>, _: u64) {
    look_at_flush(done); // of a request that was abandoned too
    STORE.with(|s| {
        let blocks = s.sent.take().unwrap_or(0);
        if s.work.is_none() {
            NEWS.store(true, Ordering::Relaxed); // another may start now
            return;
        }
        s.answer = Some(done.ok.then(|| {
            let mut data = alloc::vec![0; blocks * BLOCK];
            for (i, block) in data.as_chunks_mut().0.iter_mut().enumerate() {
                done.block(i, block);
            }
            data
        }));
    });
}

/// The first step for `goal`, once the store's table was read (`None` if
/// there is nothing left to do); `None` in `table` if the store was never
/// used.
fn plan(goal: Goal, table: Option<&Table>, disk: u64) -> Result<Option<Work>, VolumeError> {
    let crc = crate::arch::mem::crc32c;
    match goal {
        Goal::Create { name, shape, most } => {
            let id = || {
                let mut id = [0; 16];
                RANDOM.with(|g| g.fill(&mut id));
                id
            };
            let first = table.is_none().then(|| Table::first(id()));
            let mut ops = first.as_ref().map_or(Vec::new(), |t| t.write(crc));
            let before = table.or(first.as_ref()).expect("one of the two");
            let room = before.room(shape, most, disk);
            let (table, more) = before
                .create(&name, id(), (shape, room), disk, crc)
                .map_err(VolumeError::Table)?;
            ops.extend(more);
            let (ops, then) = (Steps::new(ops), Then::Nothing);
            Ok(Some(Work::Write { ops, table, then }))
        }
        Goal::Grow {
            name,
            blocks,
            files,
        } => {
            let not_found = VolumeError::Table(TableError::NotFound);
            let table = table.ok_or(not_found)?;
            let of_name = |t: &Table| t.volumes.iter().find(|v| v.name == name).cloned();
            let now = of_name(table).ok_or(not_found)?.shape;
            let (blocks, files) = (blocks.unwrap_or(now.blocks), files.unwrap_or(now.files));
            let (table, ops) = table
                .grow(&name, blocks, files, crc)
                .map_err(VolumeError::Table)?;
            let entry = of_name(&table).expect("it was there");
            let then = match grows(&entry)? {
                Some(grows) => Then::Grow(grows),
                None => Then::Nothing,
            };
            let ops = Steps::new(ops);
            Ok(Some(Work::Write { ops, table, then }))
        }
        #[cfg(feature = "control")]
        Goal::Remove { name } => {
            free_to_remove(&name)?;
            let not_found = VolumeError::Table(TableError::NotFound);
            let (table, ops) = table
                .ok_or(not_found)?
                .remove(&name, crc)
                .map_err(VolumeError::Table)?;
            let (ops, then) = (Steps::new(ops), Then::Nothing);
            Ok(Some(Work::Write { ops, table, then }))
        }
        #[cfg(feature = "control")]
        Goal::List => Ok(None),
        Goal::Attach { name } => {
            let entry: Entry = table
                .and_then(|t| t.volumes.iter().find(|v| v.name == name))
                .ok_or(VolumeError::Table(TableError::NotFound))?
                .clone();
            let others = STORE.with(|s| {
                let known = s.attached.iter().any(|a| a.name == name);
                let last = s.lost.iter().find(|l| l.0 == entry.id).map(|l| l.1);
                (!known).then(|| (s.attached.iter().map(|a| a.frames).sum(), last))
            });
            let (others, last) = others.ok_or(VolumeError::Attached(true))?;
            let aside = Aside::take(entry.shape.memory(), others)?;
            let id = entry.id;
            let attach = Box::new(Attach::new(entry, last, crc));
            Ok(Some(Work::Attach {
                name,
                id,
                attach,
                aside,
            }))
        }
    }
}

/// What the volume of `entry` needs to take the size this gives it, if it is
/// attached: its memory, set aside by the check that every attach passes.
/// Refused if it failed: what it acknowledged last is in doubt.
fn grows(entry: &Entry) -> Result<Option<Grows>, VolumeError> {
    let attached = STORE.with(|s| {
        let all = s.attached.iter().map(|a| a.frames).sum();
        let a = s.attached.iter().find(|a| a.id == entry.id)?;
        Some((
            a.number,
            a.volume.clone(),
            a.leaving.is_some(),
            a.frames,
            all,
        ))
    });
    let Some((number, volume, leaving, frames, all)) = attached else {
        return Ok(None);
    };
    if volume.durable().is_err() {
        return Err(failed(leaving));
    }
    let more = entry.shape.memory().div_ceil(FRAME_SIZE) - frames;
    let aside = Aside::take(more * FRAME_SIZE, all)?;
    let none = VolumeError::NoMemory {
        needs: more * FRAME_SIZE,
        left: 0,
    };
    let growth = Growth::new(entry).ok_or(none)?;
    Ok(Some(Grows {
        number,
        aside,
        growth,
    }))
}

/// Why a volume that failed is refused: it goes with its last grant, and
/// attached again it works.
fn failed(leaving: bool) -> VolumeError {
    match leaving {
        true => VolumeError::Busy,
        false => VolumeError::Disk,
    }
}

/// Takes `data`, the answer to what `work` asked for (`None`: it asked for
/// nothing yet), and gives what it asks for next, or `None` once it is over.
fn advance(work: Work, data: Option<&[u8]>) -> Result<Option<(Work, Op)>, VolumeError> {
    let blocks = data.map_or(&[][..], |d| d.as_chunks::<BLOCK>().0);
    let work = match (work, data) {
        (Work::Open(goal), Some(_)) => {
            let disk = disk::blocks().ok_or(VolumeError::NoDisk)?;
            let table = core::array::from_fn(|i| &blocks[i]);
            let table =
                Table::open(table, disk, crate::arch::mem::crc32c).map_err(VolumeError::Refused)?;
            match table {
                Some((table, ops)) => {
                    let (ops, then) = (Steps::new(ops), Then::Plan(goal));
                    Work::Write { ops, table, then }
                }
                None => match plan(goal, None, disk)? {
                    Some(work) => work,
                    None => return Ok(None),
                },
            }
        }
        (work, _) => work,
    };
    let read = |(at, blocks)| Op::Read { at, blocks };
    match work {
        Work::Open(goal) => Ok(Some((Work::Open(goal), read((0, TABLE))))),
        Work::Write {
            mut ops,
            table,
            then,
        } => {
            // Until all of it is written, the disk may hold either table:
            // the store is read again if this fails.
            STORE.with(|s| s.table = None);
            if let Some(op) = ops.next().map_err(|_| VolumeError::Disk)? {
                return Ok(Some((Work::Write { ops, table, then }, op)));
            }
            let disk = disk::blocks().ok_or(VolumeError::NoDisk)?;
            let next = match then {
                Then::Plan(goal) => plan(goal, Some(&table), disk),
                Then::Grow(grows) => {
                    grows.take();
                    Ok(None)
                }
                Then::Nothing => Ok(None),
            };
            STORE.with(|s| s.table = Some(table));
            NEWS.store(true, Ordering::Relaxed); // for who waits to list it
            match next? {
                Some(work) => advance(work, None),
                None => Ok(None),
            }
        }
        Work::Attach {
            name,
            id,
            mut attach,
            aside,
        } => {
            if !blocks.is_empty() {
                attach
                    .done(|i, b| *b = blocks[i])
                    .map_err(VolumeError::Refused)?;
            }
            if let Some(next) = attach.next() {
                let work = Work::Attach {
                    name,
                    id,
                    attach,
                    aside,
                };
                return Ok(Some((work, read(next))));
            }
            if let Some(commit) = attach.dropped() {
                say(&name, format_args!("last commit dropped ({commit})"));
            }
            let room = STORE.with(|s| {
                let n = s.attached.len() + 1;
                s.attached.try_reserve(1).is_ok() && s.waiting.reserve(n)
            });
            if !room {
                let needs = aside.frames * FRAME_SIZE;
                return Err(VolumeError::NoMemory { needs, left: 0 });
            }
            let frames = aside.frames;
            let wants = Arc::new(AtomicBool::new(true));
            let more = Arc::new(AtomicU64::new(0));
            let (told, grown) = (wants.clone(), more.clone());
            let lock =
                |t| -> Box<dyn Lock> { Box::new(Spin(Global::new((t, aside)), told, grown)) };
            let volume = attach.finish(lock).expect("all of it was read");
            volume.held(); // the first call: what it read comes out
            STORE.with(|s| {
                s.next += 1;
                s.attached.push(Attached {
                    number: s.next,
                    name,
                    id,
                    volume,
                    frames,
                    more,
                    view: None,
                    wants,
                    due: None,
                    #[cfg(feature = "ktest")]
                    asked: 0,
                    out: 0,
                    answered: false,
                    failed: false,
                    leaving: None,
                });
            });
            Ok(None)
        }
    }
}

/// Says `what` of volume `name` on the console.
fn say(name: &[u8], what: core::fmt::Arguments<'_>) {
    use core::fmt::Write;
    let name = String::from_utf8_lossy(name);
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(&mut BootConsole),
        "volume {name}: {what}"
    );
}

/// Starts `op` on the disk; `to` takes its answer with `number`.
fn submit(op: &Op, to: disk::Receiver, number: u64) -> Result<blk::Tag, blk::Refused> {
    let data: Vec<&[u8; BLOCK]>;
    let request = match op {
        &Op::Read { at, blocks } => blk::Op::Read { block: at, blocks },
        Op::Write { at, data: d } => {
            data = d.iter().map(|d| &**d).collect();
            blk::Op::Write {
                block: *at,
                data: &data,
            }
        }
        Op::Flush => blk::Op::Flush,
    };
    disk::submit(request, to, number)
}

/// Sends `op` for `work`, which is then under way.
fn send_for(work: Work, op: Op) -> Result<(), VolumeError> {
    let reads = match op {
        Op::Read { blocks, .. } => blocks,
        _ => 0,
    };
    // Its answer is taken by this CPU only, once this is over.
    let unsent = match submit(&op, answered, 0) {
        Ok(_) => None,
        // The requests that fill it bring the next poll.
        Err(blk::Refused::Busy) => Some(op),
        Err(_) => return Err(VolumeError::Disk),
    };
    STORE.with(|s| {
        s.sent = unsent.is_none().then_some(reads);
        (s.work, s.unsent) = (Some(work), unsent);
    });
    Ok(())
}

/// Goes on with `work` after its answer `data`; gives whether it is over.
fn go_on(work: Work, data: Option<&[u8]>) -> Result<bool, VolumeError> {
    match advance(work, data)? {
        Some((work, op)) => send_for(work, op).map(|()| false),
        None => Ok(true),
    }
}

/// One step of the request under way, if the disk answered it; whether it
/// is over.
fn step() -> Option<Result<(), VolumeError>> {
    let (work, unsent, answer) = STORE.with(|s| {
        if s.answer.is_none() && s.unsent.is_none() {
            return (None, None, None);
        }
        (s.work.take(), s.unsent.take(), s.answer.take())
    });
    let work = work?;
    let over = match (unsent, answer) {
        (Some(op), _) => send_for(work, op).map(|()| false),
        (None, Some(Some(data))) => go_on(work, Some(&data)),
        (None, _) => Err(VolumeError::Disk),
    };
    (over != Ok(false)).then(|| over.map(|_| ()))
}

/// Changes what is kept of attached volume `number`.
fn change<R>(number: u32, f: impl FnOnce(&mut Attached) -> R) -> Option<R> {
    STORE.with(|s| s.attached.iter_mut().find(|a| a.number == number).map(f))
}

/// Takes the disk's answer to request `at` of a volume: the volume's number
/// and its tag.
fn volume_answered(done: &Done<'_, DirectMap>, at: u64) {
    look_at_flush(done);
    let (number, tag) = ((at >> 32) as u32, at as u32);
    let Some(volume) = change(number, |a| a.volume.clone()) else {
        return; // never: it stays until this answer
    };
    let _ = volume.done(tag, done.ok, |i, block| done.block(i, block));
    drop(volume);
    change(number, |a| (a.out, a.answered) = (a.out - 1, true));
}

/// Sends the disk what the attached volumes ask for at `now`, until it has
/// no room or they ask for nothing more: all of them, or those mounted in
/// `held`, as what a volume asks for costs whoever asks it. Any CPU may: a
/// volume gives a request that must come after others only once those are
/// answered.
pub(super) fn send(now: u64, held: Option<&Tables>) {
    let now = now / 1_000_000;
    let mut asked = 0;
    loop {
        let next = STORE.with(|s| {
            if held.is_none()
                && let Some((number, request)) = s.waiting.take()
            {
                let a = s.attached.iter().find(|a| a.number == number);
                let a = a.expect("it stays while a request of it is out");
                return Some((number, a.volume.clone(), a.wants.clone(), Some(request)));
            }
            let n = s.attached.len();
            if asked >= n {
                return None;
            }
            let mine = |a: &Attached| match held {
                Some(fs) => {
                    fs.live_mount(&a.volume).is_some() && s.waiting.volumes().all(|n| n != a.number)
                }
                None => {
                    let due = a.due.is_some_and(|at| at <= now);
                    due || a.wants.load(Ordering::Relaxed)
                }
            };
            while !mine(&s.attached[(s.first + asked) % n]) {
                asked += 1;
                if asked == n {
                    return None;
                }
            }
            let a = &mut s.attached[(s.first + asked) % n];
            a.out += 1;
            if held.is_none() {
                // Before it is asked: a call after that says so again.
                a.wants.store(false, Ordering::Relaxed);
                #[cfg(feature = "ktest")]
                (a.asked += 1);
            }
            Some((a.number, a.volume.clone(), a.wants.clone(), None))
        });
        let Some((number, volume, wants, waited)) = next else {
            return;
        };
        let had_waited = waited.is_some();
        let Some(request) = waited.or_else(|| volume.next(now)) else {
            let due = held.is_none().then(|| volume.due(now).map(|ms| now + ms));
            drop(volume);
            let leaving = change(number, |a| {
                a.out -= 1;
                a.due = due.unwrap_or(a.due);
                a.leaving.is_some()
            });
            if leaving == Some(true) {
                // The boot CPU may have passed it over for this count, and
                // nothing else may make it look again.
                disk::look();
            }
            asked += 1;
            continue;
        };
        let at = u64::from(number) << 32 | u64::from(request.tag);
        // A cell's own call goes behind those that wait, room or not.
        let sent = if held.is_some() && STORE.with(|s| s.waiting.volumes().next().is_some()) {
            Err(blk::Refused::Busy)
        } else {
            submit(&request.op, volume_answered, at)
        };
        if had_waited && !matches!(sent, Err(blk::Refused::Busy)) {
            STORE.with(|s| {
                s.waiting.served(number);
                #[cfg(feature = "ktest")]
                if let (first, n @ ..8) = &mut s.served {
                    first[*n] = number;
                    *n += 1;
                }
            });
        }
        match sent {
            Ok(_) => wants.store(true, Ordering::Relaxed), // it may have more
            Err(blk::Refused::Busy) => {
                drop(volume);
                STORE.with(|s| {
                    if had_waited {
                        return s.waiting.put_back(number, request);
                    }
                    s.waiting.push(number, request);
                    if held.is_none() {
                        s.first += asked + 1;
                    }
                });
                return;
            }
            // The disk is lost: so is the volume, until it is attached again.
            Err(_) => {
                let _ = volume.done(request.tag, false, |_, _| {});
                drop(volume);
                change(number, |a| (a.out, a.answered) = (a.out - 1, true));
                disk::look();
            }
        }
    }
}

/// Whether a tick in the slice `cpu` began at `start` ends it, though the
/// slice is not over: while the disk has requests, the boot CPU, which takes
/// its answers between slices, runs half slices, so that a commit beside a
/// busy cell waits less for each of its requests. Not at a tick that was
/// pending as the slice began: every slice makes progress.
#[inline]
pub(super) fn cuts_slice(cpu: usize, start: u64) -> bool {
    cpu == 0 && disk::busy() && now_ns().saturating_sub(start) >= rhizo_sched::SLICE_NS / 2
}

/// The last grant on `volume` went: it is detached once what changed is
/// durable, at once if nothing did.
pub(super) fn leave(volume: &Volume) {
    let commit = volume.finish().unwrap_or(0);
    let number = STORE.with(|s| {
        let a = s.attached.iter_mut().find(|a| a.volume.same(volume))?;
        (a.view, a.leaving) = (None, Some(commit));
        Some(a.number)
    });
    if let Some(number) = number {
        tell_failed(number); // before it goes
    }
    detach_left();
}

/// Detaches the volumes that nothing holds any more and gives their memory
/// back; whether there was one.
fn detach_left() -> bool {
    let mut any = false;
    loop {
        let gone = STORE.with(|s| {
            let over = |a: &Attached| {
                let behind = |n| a.volume.durable().is_ok_and(|d| d < n);
                a.out == 0 && a.leaving.is_some_and(|n| !behind(n))
            };
            let at = s.attached.iter().position(over)?;
            let gone = s.attached.swap_remove(at);
            s.first = 0;
            if s.attached.is_empty() {
                // Their room too.
                (s.attached, s.waiting) = (Vec::new(), Turns::new());
            }
            s.lost.retain(|l| l.0 != gone.id);
            s.lost.extend(gone.volume.last().map(|l| (gone.id, l)));
            Some(gone)
        });
        // Freed with no lock taken: it takes milliseconds.
        match gone {
            Some(gone) => drop(gone),
            None => return any,
        }
        NEWS.store(true, Ordering::Relaxed);
        any = true;
    }
}

/// The cells with threads that wait for a disk that answered, or lost a
/// volume, while a CPU ran them: they look when they are next taken or given
/// back, nudged ([`Shared::nudged`]).
static ANSWERED: Global<BTreeSet<u32>> = Global::new(BTreeSet::new());
/// Whether there is one: all that is read while no volume is in use.
static ANY_ANSWERED: AtomicBool = AtomicBool::new(false);

/// Whether cell `id` is in [`ANSWERED`], which it then leaves.
pub(super) fn take_answered(id: u32) -> bool {
    ANY_ANSWERED.load(Ordering::Relaxed)
        && ANSWERED.with(|cells| {
            let there = cells.remove(&id);
            ANY_ANSWERED.store(!cells.is_empty(), Ordering::Relaxed);
            there
        })
}

/// Lets the threads of `live`, nudged, that wait for a volume's disk look
/// again if it answered; nudged for anything else, they go on waiting.
pub(super) fn disk_looked(live: &mut Live) {
    if take_answered(live.cell.id) {
        live.disk_answered();
    }
}

/// What suspended cells have open on volumes: their files stay whatever
/// their names do (design D8). A cell's go as it is resumed, as it ends, and
/// those on a volume with its grant. In the order of the cells' identifiers,
/// so that a grant that goes with thousands of copies finds each at once; an
/// entry taken stays, empty, until half of them are.
static PARKED: Global<Entries> = Global::new(Entries {
    cells: Vec::new(),
    empty: 0,
});

struct Entries {
    cells: Vec<(u32, Option<Parked>)>,
    empty: usize,
}

/// Before `live`, which has volumes, is suspended: counts what it has open
/// on them against its memory and makes room for it in [`PARKED`]. `false`,
/// having changed nothing, if there is no memory for that.
pub(super) fn may_park(live: &Live) -> bool {
    let cost = live.fs.sole().parked_cost();
    if !live.frames.charge(cost) {
        return false;
    }
    let room = PARKED.with(|p| p.cells.try_reserve(1).is_ok());
    if !room {
        live.frames.credit(cost);
    }
    room
}

/// Cell `id`, captured, is about to end, suspended: what its files `fs` have
/// open on volumes is held for its resume ([`may_park`] made the room).
pub(super) fn park(id: u32, fs: &mut Fs) {
    let parked = fs.park();
    if !parked.is_empty() {
        put_parked(id, parked);
    }
}

/// In its place, which may still be there: there is room for one more.
fn put_parked(id: u32, parked: Parked) {
    PARKED.with(|p| match p.cells.binary_search_by_key(&id, |x| x.0) {
        Ok(at) => {
            p.cells[at].1 = Some(parked);
            p.empty -= 1;
        }
        Err(at) => p.cells.insert(at, (id, Some(parked))),
    });
}

fn take_parked(id: u32) -> Option<Parked> {
    PARKED.with(|p| {
        let at = p.cells.binary_search_by_key(&id, |x| x.0).ok()?;
        let parked = p.cells[at].1.take()?;
        p.empty += 1;
        if p.empty * 2 > p.cells.len() {
            p.cells.retain(|x| x.1.is_some());
            p.empty = 0;
        }
        Some(parked)
    })
}

/// Cell `id` has its files open again, or gave them up.
pub(super) fn unpark(id: u32) {
    // Closed with the table free: a volume may go with it.
    drop(take_parked(id));
}

/// Suspended cell `id` lost its grant on `volume`: what it had open there is
/// closed.
pub(super) fn close_parked(id: u32, volume: &Volume) {
    if let Some(mut parked) = take_parked(id) {
        parked.close(volume);
        if !parked.is_empty() {
            put_parked(id, parked); // where it was: room for it
        }
    }
}

impl Live {
    /// Restored from a snapshot, its volumes attached again: its threads that
    /// waited for a commit wait for one that holds their changes, or fail if
    /// the volume did not come back.
    pub(super) fn wait_again(&mut self) {
        let mut any = false;
        for t in self.cell.threads.iter_mut() {
            if let Wait::Commit { mount, number, .. } = &mut t.wait {
                (*mount, *number) = self
                    .fs
                    .on(|t| t.sync_again(*mount))
                    .unwrap_or((u32::MAX, 0));
                any = true;
            }
        }
        if any {
            self.disk_answered();
            disk::look();
        }
    }

    /// A disk one of its volumes is on answered, or a volume went; whether a
    /// thread can run now that could not.
    pub(super) fn disk_answered(&mut self) -> bool {
        self.abi.disk_answered(&mut self.cell, &mut self.fs)
    }
}

#[cfg_attr(
    not(any(feature = "ktest", feature = "bench-cell", feature = "control")),
    allow(
        dead_code,
        reason = "used by the control kernel, in-kernel tests and benchmarks"
    )
)]
impl Host {
    /// Starts making volume `name`, empty, which can grow to `most` blocks,
    /// or as far as [`Table::room`] says; [`volume_result`] says how it
    /// went.
    ///
    /// [`volume_result`]: super::volume_result
    pub fn create_volume(
        &mut self,
        name: &[u8],
        shape: Shape,
        most: Option<u32>,
    ) -> Result<(), VolumeError> {
        let name = name.to_vec();
        self.start_volume(Goal::Create { name, shape, most })
    }

    /// Starts letting volume `name`, attached or not, hold `blocks` and
    /// `files`, where given. Its cells go on meanwhile. Refused, or if the
    /// disk fails the store's table, it holds what it did.
    pub fn grow_volume(
        &mut self,
        name: &[u8],
        blocks: Option<u32>,
        files: Option<u32>,
    ) -> Result<(), VolumeError> {
        let name = name.to_vec();
        self.start_volume(Goal::Grow {
            name,
            blocks,
            files,
        })
    }

    /// Starts attaching volume `name`: its memory is set aside, then all of
    /// it is read and checked. Nothing is written.
    pub fn attach_volume(&mut self, name: &[u8]) -> Result<(), VolumeError> {
        STORE.with(|s| match s.attached.iter().find(|a| a.name == name) {
            // It goes, and can then be attached again.
            Some(a) if a.failed && a.leaving.is_some() => Err(VolumeError::Busy),
            Some(_) => Err(VolumeError::Attached(true)),
            None => Ok(()),
        })?;
        let name = name.to_vec();
        self.start_volume(Goal::Attach { name })
    }

    /// Starts granting live cell `cell` volume `name`, read-only or with
    /// `write`, mounted at `at` and named `label` in its snapshots: attached
    /// first if no cell holds it. [`volume_result`] gives the grant, as
    /// [`grant_view`](Self::grant_view) makes or refuses it; refused, the
    /// volume is attached only if other cells hold it.
    ///
    /// [`volume_result`]: super::volume_result
    #[cfg_attr(
        feature = "control",
        allow(dead_code, reason = "a request waits for the attach itself")
    )]
    pub fn grant_volume(
        &mut self,
        name: &[u8],
        cell: u32,
        at: &[u8],
        write: bool,
        label: &[u8],
    ) -> Result<(), VolumeError> {
        let known = STORE.with(|s| {
            if s.work.is_some() || s.sent.is_some() {
                return Err(VolumeError::Busy);
            }
            Ok(s.attached.iter().any(|a| a.name == name))
        })?;
        let to = Receiver {
            name: name.to_vec(),
            cell,
            at: at.to_vec(),
            write,
            label: label.to_vec(),
        };
        if known {
            let g = self.grant_attached(&to)?;
            STORE.with(|s| s.result = Some(Ok(Some(g))));
            return Ok(());
        }
        self.attach_volume(name)?;
        STORE.with(|s| s.receiver = Some(to));
        Ok(())
    }

    /// Starts removing volume `name`, which no cell holds: `Busy` while it is
    /// being detached.
    #[cfg(feature = "control")]
    pub fn remove_volume(&mut self, name: &[u8]) -> Result<(), VolumeError> {
        free_to_remove(name)?;
        let name = name.to_vec();
        self.start_volume(Goal::Remove { name })
    }

    /// Starts reading the store's table, unless the kernel has it: then
    /// [`volumes_made`] gives it.
    #[cfg(feature = "control")]
    pub fn read_volumes(&mut self) -> Result<(), VolumeError> {
        self.start_volume(Goal::List)
    }

    fn start_volume(&mut self, goal: Goal) -> Result<(), VolumeError> {
        let disk = disk::blocks().ok_or(VolumeError::NoDisk)?;
        let table = STORE.with(|s| {
            if s.work.is_some() || s.sent.is_some() {
                return Err(VolumeError::Busy);
            }
            #[cfg(feature = "control")]
            debug_assert!(s.result.is_none(), "a result nobody took");
            (s.result, s.receiver) = (None, None);
            Ok(s.table.clone())
        })?;
        let work = match table {
            Some(table) => plan(goal, Some(&table), disk)?,
            None => Some(Work::Open(goal)),
        };
        // Over at once if the disk has nothing to do for it.
        if work.map_or(Ok(true), |work| go_on(work, None))? {
            STORE.with(|s| s.result = Some(Ok(None)));
            NEWS.store(true, Ordering::Relaxed);
        }
        self.wire_due = 0;
        Ok(())
    }
}

/// Whether volume `name` can be removed as far as cells go: none holds it,
/// and it is not being detached (`Busy`).
#[cfg(feature = "control")]
fn free_to_remove(name: &[u8]) -> Result<(), VolumeError> {
    STORE.with(|s| match s.attached.iter().find(|a| a.name == name) {
        Some(a) if a.leaving.is_some() => Err(VolumeError::Busy),
        Some(_) => Err(VolumeError::Attached(true)),
        None => Ok(()),
    })
}

/// A volume of the store.
#[cfg(feature = "control")]
pub struct Made {
    pub entry: Entry,
    /// The live view cells hold it by.
    pub view: Option<u32>,
    /// [`Volume::used`], while it is attached.
    pub used: Option<(u32, u32)>,
}

/// The volumes of the store as last read.
#[cfg(feature = "control")]
pub fn volumes_made() -> Vec<Made> {
    STORE.with(|s| {
        let made = s.table.as_ref().map_or(&[][..], |t| &t.volumes[..]);
        let row = |v: &Entry| {
            let attached = s.attached.iter().find(|a| a.id == v.id);
            Made {
                entry: v.clone(),
                view: attached.and_then(|a| a.view),
                used: attached.and_then(|a| a.volume.used()),
            }
        };
        made.iter().map(row).collect()
    })
}

/// Whether the kernel has the store's table, for [`volumes_made`].
#[cfg(feature = "control")]
pub fn volumes_known() -> bool {
    STORE.with(|s| s.table.is_some())
}

/// Whether volume `name` is attached, for a grant to be made at once.
#[cfg(feature = "control")]
pub fn volume_attached(name: &[u8]) -> bool {
    STORE.with(|s| {
        let a = s.attached.iter().find(|a| a.name == name);
        a.is_some_and(|a| !a.failed || a.leaving.is_none())
    })
}

/// Frames set aside for all volumes.
#[cfg(feature = "bench-cell")]
pub(super) fn frames_aside() -> u64 {
    STORE.with(|s| s.attached.iter().map(|a| a.frames).sum())
}

/// Whether live view `v` is of a volume.
#[cfg(feature = "control")]
pub fn is_volume(v: u32) -> bool {
    super::views::stored(v)
}

/// Whether what a request on volumes may wait for came since this last
/// said so to one that takes it.
#[cfg(feature = "control")]
pub fn volume_news(take: bool) -> bool {
    match take {
        true => NEWS.swap(false, Ordering::Relaxed),
        false => NEWS.load(Ordering::Relaxed),
    }
}

/// Commits that a save or the power off waits for: attached volumes by
/// number, each with the commit that holds its changes so far.
#[cfg(feature = "control")]
pub type Commits = Vec<(u32, u64)>;

/// Whether each of `commits` is durable, or its volume detached, which
/// comes after that; `Disk` if a disk failed first.
#[cfg(feature = "control")]
pub fn commits_durable(commits: &Commits) -> Result<bool, VolumeError> {
    for &(number, commit) in commits {
        let volume = change(number, |a| a.volume.clone());
        if let Some(volume) = volume
            && volume.durable().map_err(|_| VolumeError::Disk)? < commit
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// In the records of `snapshot`, of a template: no commit after the last
/// durable one. Its record is made as it is saved, with the commit of what
/// other cells change meanwhile; what it has open is older, and was waited
/// for ([`Host::ask_commits`]). `false`: no memory to write them again.
#[cfg(feature = "control")]
#[must_use]
pub fn record_durable(snapshot: &mut Snapshot) -> bool {
    if !snapshot.has_handles() {
        return true;
    }
    let Some(mut handles) = recorded_handles(snapshot) else {
        return false;
    };
    let mut any = false;
    for h in &mut handles.handles {
        if let HandleKind::Volume { id, commit } = &mut h.kind {
            let volume = STORE.with(|s| {
                let a = s.attached.iter().find(|a| a.id == *id);
                a.map(|a| a.volume.clone())
            });
            let durable = volume.and_then(|v| v.durable().ok());
            *commit = durable.map_or(*commit, |d| d.min(*commit));
            any = true;
        }
    }
    !any || snapshot.set_handles(&handles)
}

#[cfg(feature = "control")]
impl Host {
    /// As [`grant_volume`](Self::grant_volume), of a volume attached by now:
    /// the grant is made at once.
    pub fn grant_attached_volume(
        &mut self,
        name: &[u8],
        cell: u32,
        at: &[u8],
        write: bool,
        label: &[u8],
    ) -> Result<u32, VolumeError> {
        self.grant_attached(&Receiver {
            name: name.to_vec(),
            cell,
            at: at.to_vec(),
            write,
            label: label.to_vec(),
        })
    }

    /// Detaches volume `name` if it was attached for a cell that did not
    /// get it, and no other holds it.
    pub fn release_volume(&mut self, name: &[u8]) {
        self.leave_unheld(name);
    }

    /// Asks for the commit of what the volumes that `cells` hold have not
    /// made durable, and gives those to wait for.
    pub fn ask_commits(&mut self, cells: &[u32]) -> Result<Commits, VolumeError> {
        if STORE.with(|s| s.attached.is_empty()) {
            return Ok(Vec::new());
        }
        let views: Vec<u32> = self.with_handles(|_, _, grants| {
            let held = cells.iter().flat_map(|&c| grants.held_by(c));
            let view = |x: &rhizo_cap::Grant| match x.object() {
                rhizo_cap::Object::View(v) => Some(v),
                _ => None,
            };
            held.filter_map(|(_, x)| view(x)).collect()
        });
        let volumes: Vec<(u32, Volume)> = STORE.with(|s| {
            let held = |a: &&Attached| a.view.is_some_and(|v| views.contains(&v));
            let volume = |a: &Attached| (a.number, a.volume.clone());
            s.attached.iter().filter(held).map(volume).collect()
        });
        let ask = |(number, v): (u32, Volume)| match v.finish() {
            Ok(commit) => Ok((number, commit)),
            Err(_) => Err(VolumeError::Disk),
        };
        volumes.into_iter().map(ask).collect()
    }

    /// Before the power off, with no cell running any more: makes what
    /// every volume holds durable. A disk that fails ends the wait, and so
    /// does one that leaves a request without an answer for 30 s
    /// (`disk::REQUEST_NS`): it is given up whole.
    pub fn commit_all(&mut self) {
        abandon_volume_request();
        let numbers: Vec<u32> = STORE.with(|s| s.attached.iter().map(|a| a.number).collect());
        let mut commits: Commits = Vec::new();
        for number in numbers {
            let volume = change(number, |a| a.volume.clone());
            commits.extend(volume.and_then(|v| Some((number, v.finish().ok()?))));
        }
        while !commits.is_empty() {
            let now = now_ns();
            self.poll_disk(now);
            commits.retain(|&c| commits_durable(&Vec::from([c])) == Ok(false));
            if !commits.is_empty() {
                idle_until(now + WIRE_PERIOD_NS);
            }
        }
    }
}

/// How the last request ended, with the grant it made, if any; `None`
/// while it is under way, and once this said it.
#[cfg_attr(
    not(any(feature = "ktest", feature = "bench-cell", feature = "control")),
    allow(
        dead_code,
        reason = "used by the control kernel, in-kernel tests and benchmarks"
    )
)]
pub fn volume_result() -> Option<Result<Option<u32>, VolumeError>> {
    STORE.with(|s| s.result.take())
}

/// Drops the request under way, if any, with all it holds and what
/// [`volume_result`] was to say: also what a host that goes does.
pub fn abandon_volume_request() {
    let work = STORE.with(|s| {
        (s.answer, s.unsent, s.receiver, s.result) = (None, None, None, None);
        s.work.take()
    });
    drop(work);
}

/// Detaches volume `name`, which no cell holds, once its changes are
/// durable.
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub fn detach_volume(name: &[u8]) -> Result<(), VolumeError> {
    let volume = STORE.with(|s| {
        let free = |a: &&Attached| a.name == name && a.view.is_none() && a.leaving.is_none();
        s.attached.iter().find(free).map(|a| a.volume.clone())
    });
    leave(&volume.ok_or(VolumeError::Attached(false))?);
    Ok(())
}

impl Host {
    /// Takes what the disk answered by `now`, does one step of the request
    /// on volumes under way, sends what volumes ask for, wakes the cells
    /// they answer and detaches those nothing holds. The next poll is soon
    /// while the disk is busy, else when a volume commits by itself.
    #[cold]
    #[inline(never)]
    pub fn poll_disk(&mut self, now: u64) {
        disk::poll(now);
        let mut news = false;
        if let Some(over) = step() {
            let to = STORE.with(|s| s.receiver.take());
            let over = over.and_then(|()| to.map(|to| self.grant_attached(&to)).transpose());
            STORE.with(|s| s.result = Some(over));
            NEWS.store(true, Ordering::Relaxed);
            news = true;
        }
        #[cfg(feature = "ktest")]
        let held = SENDS_HELD.load(Ordering::Relaxed);
        #[cfg(not(feature = "ktest"))]
        let held = false;
        if !held {
            send(now, None);
        }
        while let Some((number, view)) = STORE.with(|s| {
            let a = s.attached.iter_mut().find(|a| a.answered)?;
            a.answered = false;
            Some((a.number, a.view))
        }) {
            NEWS.store(true, Ordering::Relaxed);
            tell_failed(number);
            if let Some(v) = view {
                news |= self.wake_holders(v);
            }
        }
        news |= detach_left();
        let busy = disk::busy();
        let due = due(now);
        let delay = match due {
            _ if news => 0,
            _ if busy => WIRE_PERIOD_NS,
            Some(ms) => (ms * 1_000_000).max(WIRE_PERIOD_NS),
            None => return,
        };
        if due.is_some() {
            disk::look(); // polled again, whatever the cells wait for
        }
        self.wire_delay = Some(self.wire_delay.map_or(delay, |d| d.min(delay)));
        self.wire_due = self.wire_due.min(now + delay.max(WIRE_PERIOD_NS));
    }

    /// Grants attached volume `to.name` as [`grant_volume`](Self::grant_volume)
    /// says.
    fn grant_attached(&mut self, to: &Receiver) -> Result<u32, VolumeError> {
        let (v, _) = Self::view_on(&to.name).inspect_err(|e| {
            if matches!(e, VolumeError::Grant(_)) {
                self.leave_unheld(&to.name); // no number for its view
            }
        })?;
        let granted = self.grant_view(v, to.cell, &to.at, to.write, &to.label);
        granted.map_err(|e| {
            self.leave_unheld(&to.name);
            VolumeError::Grant(e)
        })
    }

    /// The live view of attached volume `name`, numbered if it has none, and
    /// the volume, which is no longer about to go.
    fn view_on(name: &[u8]) -> Result<(u32, Volume), VolumeError> {
        let (volume, view, leaving) = STORE.with(|s| {
            let a = s.attached.iter().find(|a| a.name == name);
            let a = a.ok_or(VolumeError::Attached(false))?;
            Ok((a.volume.clone(), a.view, a.leaving.is_some()))
        })?;
        if volume.durable().is_err() {
            return Err(failed(leaving));
        }
        let v = match view {
            Some(v) => v,
            None => {
                let v = view_number().ok_or(VolumeError::Grant(rhizo_cap::Error::NoMemory))?;
                enter_view(v, volume.clone(), 0, true);
                v
            }
        };
        STORE.with(|s| {
            let a = s.attached.iter_mut().find(|a| a.volume.same(&volume));
            let a = a.expect("still attached");
            (a.view, a.leaving) = (Some(v), None);
        });
        Ok((v, volume))
    }

    /// Detaches volume `name`, if it is attached and no cell holds it.
    fn leave_unheld(&mut self, name: &[u8]) {
        let attached = STORE.with(|s| {
            let a = s.attached.iter().find(|a| a.name == name)?;
            a.leaving.is_none().then(|| (a.volume.clone(), a.view))
        });
        match attached {
            Some((_, Some(v))) => {
                let object = rhizo_cap::Object::View(v);
                if !self.with_handles(|_, _, grants| grants.on(object).next().is_some()) {
                    self.end_view(v, None);
                }
            }
            Some((volume, None)) => leave(&volume),
            None => {}
        }
    }

    /// Whether each label that `binds` gives a volume is recorded in one of
    /// `loaded`, the handles of the cells to load; else says which is not.
    pub(super) fn volumes_recorded(loaded: &[Handles], binds: &mut Binds<'_>) -> bool {
        let records = loaded.iter().flat_map(|h| &h.handles);
        let missing = binds.volumes.iter().find(|b| {
            !records.clone().any(|r| {
                matches!(r.kind, HandleKind::Volume { .. }) && r.label.as_bytes() == b.label
            })
        });
        binds.volume_refused = missing.map(|b| (b.label.clone(), VolumeError::Unrecorded));
        missing.is_none()
    }

    /// Grants cell `id`, loaded from bytes and not yet run, the volumes that
    /// `binds` give the labels among `records`, mounted in its files `fs`
    /// where they were and what was open there open again. `false`, saying
    /// why in `binds`, once one is refused: the cell is then to go.
    #[cold]
    #[inline(never)]
    pub(super) fn bind_volumes(
        &mut self,
        id: u32,
        fs: &mut Fs,
        records: &[rhizo_snapshot::Handle],
        binds: &mut Binds<'_>,
    ) -> bool {
        for r in records {
            let HandleKind::Volume { id: of, commit } = r.kind else {
                continue;
            };
            let bind = binds.volumes.iter().find(|b| b.label == r.label.as_bytes());
            let Some(b) = bind else { continue };
            match self.bind_volume(id, fs, r, (of, commit), b) {
                Ok(true) if !binds.newer.contains(&b.name) => binds.newer.push(b.name.clone()),
                Ok(_) => {}
                Err(e) => {
                    binds.volume_refused = Some((b.label.clone(), e));
                    return false;
                }
            }
        }
        true
    }

    /// Grants cell `id` with files `fs` the volume `b` gives for `record`,
    /// of volume `of` at `commit`; whether it changed after that commit.
    fn bind_volume(
        &mut self,
        id: u32,
        fs: &mut Fs,
        record: &rhizo_snapshot::Handle,
        (of, commit): ([u8; 16], u64),
        b: &VolumeBind,
    ) -> Result<bool, VolumeError> {
        let (v, volume) = Self::view_on(&b.name)?;
        let last = volume.durable().map_err(|_| VolumeError::Disk)?;
        let (now, made) = volume.stored().expect("a volume on disk");
        if now != of {
            return Err(VolumeError::Other);
        }
        if last < commit {
            return Err(VolumeError::Older {
                recorded: commit,
                last,
            });
        }
        let write = b.write && record.rights.contains(rhizo_cap::Rights::WRITE);
        self.view_grant(v, id, write, &b.label)
            .map_err(VolumeError::Grant)?;
        let at = record.socket.expect("a view's record has one") as usize;
        fs.attach(at, &volume, write)
            .map_err(|e| VolumeError::Grant(super::views::refused(e)))?;
        Ok(made > commit)
    }

    /// Cells were not loaded: detaches the volumes of `binds` that no cell
    /// holds.
    pub(super) fn unbind_volumes(&mut self, binds: &Binds<'_>) {
        for b in binds.volumes {
            self.leave_unheld(&b.name);
        }
    }

    /// The disk answered live view `v`'s volume: the threads of the cells
    /// that hold it look again. Returns whether a cell can run now that
    /// could not.
    fn wake_holders(&mut self, v: u32) -> bool {
        let object = rhizo_cap::Object::View(v);
        let holders: Vec<u32> = self.with_handles(|_, _, grants| {
            let on = grants.on(object);
            on.map(|(_, x)| x.holder()).collect()
        });
        let mut woken = false;
        for id in holders {
            let looked = self.locked_with(|s, tree| {
                // Not looked for while it runs: that walks every queue and
                // sleeper.
                if running_on(s, id) != 0 {
                    // Under the host's lock: before the cell is filed.
                    ANSWERED.with(|cells| cells.insert(id));
                    ANY_ANSWERED.store(true, Ordering::Relaxed);
                    s.nudged.insert(id);
                    return false;
                }
                let live = s.find_mut(Some(tree), id);
                live.is_some_and(|l| !l.cell.threads.is_runnable() & l.disk_answered())
            });
            if looked {
                self.rouse(id);
                woken = true;
            }
        }
        woken
    }

    /// Live cell `id`, in the scheduler as waiting, has a thread that can
    /// run: it joins a run queue. Its other threads wait on.
    pub(super) fn rouse(&mut self, id: u32) {
        // Not `Scheduler::remove` here: with a second caller it is no longer
        // inlined where every cell's end takes it out.
        if let Some((live, _)) = self.take_to_end(id) {
            self.requeue(live, None);
        }
    }
}

/// In how many milliseconds from `now` a volume is to be asked again.
fn due(now: u64) -> Option<u64> {
    let now = now / 1_000_000;
    STORE.with(|s| {
        let due = |a: &Attached| match a.wants.load(Ordering::Relaxed) {
            true => Some(0),
            false => a.due.map(|at| at.saturating_sub(now)),
        };
        s.attached.iter().filter_map(due).min()
    })
}

/// The boot CPU's poll sends nothing for volumes (tests).
#[cfg(feature = "ktest")]
static SENDS_HELD: AtomicBool = AtomicBool::new(false);

/// Leaves what volumes ask for to the calls that wait for it, while `hold`
/// (tests).
#[cfg(feature = "ktest")]
pub fn hold_volume_sends(hold: bool) {
    SENDS_HELD.store(hold, Ordering::Relaxed);
}

/// Whether a commit of attached volume `name` is under way (tests).
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub fn volume_commits(name: &[u8]) -> bool {
    attached_volume(name).is_committing()
}

/// Attached volume `name` (tests and benchmarks).
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub(super) fn attached_volume(name: &[u8]) -> Volume {
    STORE.with(|s| {
        let a = s.attached.iter().find(|a| a.name == name);
        a.expect("attached").volume.clone()
    })
}

/// The number of attached volume `name` (tests).
#[cfg(feature = "ktest")]
pub fn volume_number(name: &[u8]) -> u32 {
    STORE.with(|s| {
        let a = s.attached.iter().find(|a| a.name == name);
        a.expect("attached").number
    })
}

/// The volumes of the requests that wait as the disk had no room for them,
/// and the first of those that did to be served since this was last called
/// (tests).
#[cfg(feature = "ktest")]
pub fn volumes_served() -> (Vec<u32>, Vec<u32>) {
    STORE.with(|s| {
        let (first, n) = core::mem::take(&mut s.served);
        (s.waiting.volumes().collect(), first[..n].to_vec())
    })
}

/// How often the boot CPU asked attached volume `name` for requests (tests).
#[cfg(feature = "ktest")]
pub fn volume_asked(name: &[u8]) -> u64 {
    STORE.with(|s| {
        let a = s.attached.iter().find(|a| a.name == name);
        a.expect("attached").asked
    })
}

/// Whether an attached volume has changes that are not durable yet.
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub fn volumes_change() -> bool {
    due(now_ns()).is_some()
}

/// Says on the console that volume `number` failed, once.
fn tell_failed(number: u32) {
    let news = change(number, |a| {
        let news = !a.failed && a.volume.durable().is_err();
        a.failed |= news;
        news.then(|| a.name.clone())
    });
    if let Some(name) = news.flatten() {
        let what = "the disk failed it: its calls fail until it is detached";
        say(&name, format_args!("{what}"));
    }
}
