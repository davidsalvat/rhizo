//! Volumes in the host (designs D2 and D5 of `add-volumes`): the store on
//! the VM's disk, the volumes made in it, and those attached, each with the
//! memory set aside for it.
//!
//! One request is under way at a time. It waits for the disk without a CPU:
//! each time the boot CPU's poll finds an answer it takes one bounded step
//! and sends the next read or write. What a request holds goes back when it
//! is dropped, wherever it had come to.
//!
//! Lock order: the disk's lock before [`STORE`], so nothing is sent to the
//! disk with [`STORE`] taken.

use super::*;
use crate::disk;
use rhizo_fs::Volume;
use rhizo_fs::store::Op;
use rhizo_fs::store::attach::{Attach, TableError};
use rhizo_fs::store::format::{Entry, Refused, Shape, TABLE, Table};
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
        if frames > left || !cells_may_take(needs) {
            let left = left.min(memory::free_for_cells()) * FRAME_SIZE;
            return Err(VolumeError::NoMemory { needs, left });
        }
        memory::RESERVE.hold(frames);
        Ok(Self {
            frames,
            kept: frames,
        })
    }

    /// The volume holds `bytes` of it now.
    fn used(&mut self, bytes: u64) {
        let kept = self.frames.saturating_sub(bytes.div_ceil(FRAME_SIZE));
        memory::RESERVE.release(self.kept);
        memory::RESERVE.hold(kept);
        self.kept = kept;
    }
}

impl Drop for Aside {
    fn drop(&mut self) {
        memory::RESERVE.release(self.kept);
    }
}

struct Attached {
    name: Vec<u8>,
    /// Dropped before its memory is given back.
    _volume: Volume,
    aside: Aside,
}

/// What was asked for.
enum Goal {
    Create { name: Vec<u8>, shape: Shape },
    Attach { name: Vec<u8> },
}

/// What is done for it, one request of the disk after another.
enum Work {
    /// Reading the store's table.
    Open(Goal),
    /// Writing `ops`, after which `table` is the store's.
    Write {
        ops: alloc::vec::IntoIter<Op>,
        table: Table,
    },
    Attach {
        name: Vec<u8>,
        attach: Box<Attach>,
        aside: Aside,
    },
}

struct Store {
    /// The volume table, once read.
    table: Option<Table>,
    attached: Vec<Attached>,
    work: Option<Work>,
    /// The blocks the request at the disk reads, until it is answered. One
    /// whose work was abandoned is waited for all the same: no later write
    /// may pass it.
    sent: Option<usize>,
    /// Its answer: what it read, or `None` if it failed.
    answer: Option<Option<Vec<u8>>>,
    /// The request to send again, as the disk had no room for it.
    unsent: Option<Op>,
    result: Option<Result<(), VolumeError>>,
}

static STORE: Global<Store> = Global::new(Store {
    table: None,
    attached: Vec::new(),
    work: None,
    sent: None,
    answer: None,
    unsent: None,
    result: None,
});

/// Takes the disk's answer.
fn answered(done: &Done<'_, DirectMap>) {
    STORE.with(|s| {
        let blocks = s.sent.take().unwrap_or(0);
        if s.work.is_none() {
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

/// The first step for `goal`, once the store's table was read; `None` in
/// `table` if the store was never used.
fn plan(goal: Goal, table: Option<&Table>, disk: u64) -> Result<Work, VolumeError> {
    let crc = crate::arch::mem::crc32c;
    match goal {
        Goal::Create { name, shape } => {
            let id = || {
                let mut id = [0; 16];
                RANDOM.with(|g| g.fill(&mut id));
                id
            };
            let first = table.is_none().then(|| Table::first(id()));
            let mut ops = first.as_ref().map_or(Vec::new(), |t| t.write(crc));
            let before = table.or(first.as_ref()).expect("one of the two");
            let (table, more) = before
                .create(&name, id(), shape, disk, crc)
                .map_err(VolumeError::Table)?;
            ops.extend(more);
            let ops = ops.into_iter();
            Ok(Work::Write { ops, table })
        }
        Goal::Attach { name } => {
            let entry: Entry = table
                .and_then(|t| t.volumes.iter().find(|v| v.name == name))
                .ok_or(VolumeError::Table(TableError::NotFound))?
                .clone();
            let others = STORE.with(|s| {
                let known = s.attached.iter().any(|a| a.name == name);
                (!known).then(|| s.attached.iter().map(|a| a.aside.frames).sum())
            });
            let others = others.ok_or(VolumeError::Attached(true))?;
            let aside = Aside::take(entry.shape.memory(), others)?;
            let attach = Box::new(Attach::new(entry, None, crc));
            Ok(Work::Attach {
                name,
                attach,
                aside,
            })
        }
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
            let table = Table::decode(table, disk, crate::arch::mem::crc32c)
                .map_err(VolumeError::Refused)?;
            let work = plan(goal, table.as_ref(), disk)?;
            STORE.with(|s| s.table = table);
            work
        }
        (work, _) => work,
    };
    let read = |(at, blocks)| Op::Read { at, blocks };
    match work {
        Work::Open(goal) => Ok(Some((Work::Open(goal), read((0, TABLE))))),
        Work::Write { mut ops, table } => {
            // Until all of it is written, the disk may hold either table:
            // the store is read again if this fails.
            STORE.with(|s| s.table = None);
            if let Some(op) = ops.next() {
                return Ok(Some((Work::Write { ops, table }, op)));
            }
            STORE.with(|s| s.table = Some(table));
            Ok(None)
        }
        Work::Attach {
            name,
            mut attach,
            mut aside,
        } => {
            if !blocks.is_empty() {
                attach
                    .done(|i, b| *b = blocks[i])
                    .map_err(VolumeError::Refused)?;
            }
            if let Some(next) = attach.next() {
                let work = Work::Attach {
                    name,
                    attach,
                    aside,
                };
                return Ok(Some((work, read(next))));
            }
            if let Some(commit) = attach.dropped() {
                use core::fmt::Write;
                let _ = writeln!(
                    rhizo_hal::ConsoleWriter(&mut BootConsole),
                    "volume {}: last commit dropped ({commit})",
                    alloc::string::String::from_utf8_lossy(&name)
                );
            }
            let volume = attach.finish(spin).expect("all of it was read");
            aside.used(volume.held());
            let _volume = volume;
            STORE.with(|s| {
                s.attached.push(Attached {
                    name,
                    _volume,
                    aside,
                });
            });
            Ok(None)
        }
    }
}

/// Sends `op` for `work`, which is then under way.
fn send(work: Work, op: Op) -> Result<(), VolumeError> {
    let reads = match op {
        Op::Read { blocks, .. } => blocks,
        _ => 0,
    };
    let data: Vec<&[u8; BLOCK]>;
    let request = match &op {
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
    // Its answer is taken by this CPU only, once this is over.
    let unsent = match disk::submit(request, answered) {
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
        Some((work, op)) => send(work, op).map(|()| false),
        None => Ok(true),
    }
}

/// One step of the request under way, if the disk answered it.
fn step() {
    let (work, unsent, answer) = STORE.with(|s| {
        if s.answer.is_none() && s.unsent.is_none() {
            return (None, None, None);
        }
        (s.work.take(), s.unsent.take(), s.answer.take())
    });
    let Some(work) = work else { return };
    let over = match (unsent, answer) {
        (Some(op), _) => send(work, op).map(|()| false),
        (None, Some(Some(data))) => go_on(work, Some(&data)),
        (None, _) => Err(VolumeError::Disk),
    };
    if over != Ok(false) {
        STORE.with(|s| s.result = Some(over.map(|_| ())));
    }
}

#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests; grants use it next")
)]
impl Host {
    /// Starts making volume `name`, empty; [`volume_result`] says how it
    /// went.
    pub fn create_volume(&mut self, name: &[u8], shape: Shape) -> Result<(), VolumeError> {
        let name = name.to_vec();
        self.start_volume(Goal::Create { name, shape })
    }

    /// Starts attaching volume `name`: its memory is set aside, then all of
    /// it is read and checked. Nothing is written.
    pub fn attach_volume(&mut self, name: &[u8]) -> Result<(), VolumeError> {
        let name = name.to_vec();
        self.start_volume(Goal::Attach { name })
    }

    fn start_volume(&mut self, goal: Goal) -> Result<(), VolumeError> {
        let disk = disk::blocks().ok_or(VolumeError::NoDisk)?;
        let table = STORE.with(|s| {
            if s.work.is_some() || s.sent.is_some() {
                return Err(VolumeError::Busy);
            }
            s.result = None;
            Ok(s.table.clone())
        })?;
        let work = match table {
            Some(table) => plan(goal, Some(&table), disk)?,
            None => Work::Open(goal),
        };
        go_on(work, None)?;
        self.wire_due = 0;
        Ok(())
    }
}

/// How the last request ended; `None` while it is under way, and once
/// this said it.
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests; grants use it next")
)]
pub fn volume_result() -> Option<Result<(), VolumeError>> {
    STORE.with(|s| s.result.take())
}

/// Drops the request under way, if any, with all it holds: also what a host
/// that goes does.
pub fn abandon_volume_request() {
    let work = STORE.with(|s| {
        (s.answer, s.unsent) = (None, None);
        s.work.take()
    });
    drop(work);
}

/// Detaches volume `name`, which no cell has, and gives its memory
/// back.
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests; grants use it next")
)]
pub fn detach_volume(name: &[u8]) -> Result<(), VolumeError> {
    let gone = STORE.with(|s| {
        let at = s.attached.iter().position(|a| a.name == name)?;
        let gone = s.attached.swap_remove(at);
        if s.attached.is_empty() {
            s.attached = Vec::new(); // its room too
        }
        Some(gone)
    });
    // Freed with no lock taken: it takes milliseconds.
    gone.map(drop).ok_or(VolumeError::Attached(false))
}

impl Host {
    /// Takes what the disk answered by `now` and does one step of the
    /// request on volumes under way, with the next poll soon while the disk
    /// has requests.
    #[cold]
    #[inline(never)]
    pub fn poll_disk(&mut self, now: u64) {
        disk::poll(now);
        step();
        if disk::in_flight() {
            self.wire_delay = Some(
                self.wire_delay
                    .map_or(WIRE_PERIOD_NS, |d| d.min(WIRE_PERIOD_NS)),
            );
            self.wire_due = self.wire_due.min(now + WIRE_PERIOD_NS);
        }
    }
}
