//! Advisory file locks (change `add-file-locks`): `flock` locks, which are
//! two bits of the description that holds them, and byte ranges (`fcntl`), a
//! list the files hold from the first one on. In a volume `flock` locks are
//! in the list too, so that no call walks all that its cells have open.
//!
//! The locks on a cell's own files are in its tables, those on a volume's
//! beside the volume's ([`Locks`]), where all its cells look, under the
//! volume's lock: a copy of the volume has none of them, and no lock copies
//! tables the two share. A cell is known there by its identifier, 0 in its
//! own tables, which a copy of it holds too. A [`Locker`] in the mount says
//! that the cell locked something there, and takes its locks away with it.

use super::view::{ViewFd, Volume};
use super::*;

/// Set in a description's flags while it holds a `flock` lock: a shared one
/// or an exclusive one, never both. Above every `open` flag, and in what a
/// snapshot holds of a description. In no volume.
const SHARED: u32 = 1 << 28;
const EXCLUSIVE: u32 = 1 << 29;
pub(crate) const FLOCK: u32 = SHARED | EXCLUSIVE;

/// Ranges a cell may lock on its own files, and in one volume (design D3).
pub const LOCKS_MAX: usize = 1024;
pub const VOLUME_LOCKS_MAX: usize = 256;
/// Locks of all cells in one volume, through which each call looks with the
/// volume's lock held. Who may write there may lock its files anyway.
const VOLUME_ALL_MAX: usize = 4096;
/// Cells that wait for a lock in one volume at once.
const WAITS_MAX: usize = 1024;
/// Bytes a place in the list of locked ranges counts against the cell's
/// memory.
const LOCK_COST: u64 = 48;
/// Places the list grows by, and has at most without a range in them.
const STEP: usize = 16;
/// Bytes one more lock counts, with one it cuts in two.
const LOCK_ROOM: u64 = STEP as u64 * LOCK_COST;
/// Bytes a cell that asked for a lock in a volume counts for it, whatever
/// it holds, until its view goes: all it can lock there, and its wait, with
/// room for as many again in lists that grew.
const VOLUME_ROOM: u64 = VOLUME_LOCKS_MAX as u64 * LOCK_COST
    + 2 * (size_of::<(Option<Ino>, u32)>() + size_of::<u32>()) as u64;
/// The last byte a range can hold, as on Linux (`OFFSET_MAX`).
pub const LAST: u64 = i64::MAX as u64;

/// A range `first..=last` of a file, locked for reading or, if `exclusive`,
/// for writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub first: u64,
    pub last: u64,
    pub exclusive: bool,
}

impl Range {
    fn overlaps(&self, other: &Range) -> bool {
        self.first <= other.last && other.first <= self.last
    }

    /// Whether the two have a byte in common or none between them.
    fn touches(&self, other: &Range) -> bool {
        self.first <= other.last + 1 && other.first <= self.last + 1
    }
}

/// Who holds a locked range, or asks for one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holder {
    /// The process (`F_SETLK`).
    Process,
    /// The description of the descriptor (`F_OFD_SETLK`).
    Description,
}

impl Holder {
    /// As process `process` of `cell`, or as its description `d`.
    fn of(self, (cell, process): (u32, u32), d: u32) -> By {
        By {
            cell,
            process: if self == Holder::Process { process } else { 0 },
            desc: (self == Holder::Description).then_some(d),
            flock: false,
        }
    }
}

/// What holds a range: a cell and, unless its process does, the description;
/// in a volume by `flock`, the whole file, which no range excludes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct By {
    cell: u32,
    /// Of the cell's crew ([`Tables::process`]).
    process: u32,
    desc: Option<u32>,
    flock: bool,
}

/// A locked range that keeps a holder from another ([`Tables::lock_on`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    pub holder: Holder,
    /// Whether another cell holds it.
    pub elsewhere: bool,
    pub range: Range,
}

/// Cell `cell` asked for locks on files of `volume`. Dropped with the mount
/// it is in, it takes the cell's locks there and its wait away.
#[derive(Debug)]
pub(crate) struct Locker {
    volume: Volume,
    cell: u32,
}

impl Drop for Locker {
    fn drop(&mut self) {
        self.volume.locks(|_, l| {
            l.waiting.retain(|w| w.1 != self.cell);
            l.leave(|l| l.by.cell == self.cell);
        });
    }
}

/// What a cell holds locks by in a volume, in order: descriptions (`true`)
/// and, by its process, inodes.
struct Holds {
    held: [(bool, u32); VOLUME_LOCKS_MAX],
    len: usize,
}

impl Holds {
    fn of(cell: u32, volume: &Volume) -> Self {
        let mut held = [(false, 0); VOLUME_LOCKS_MAX];
        let len = volume.locks(|_, l| {
            let own = l.held.iter().filter(|l| l.by.cell == cell);
            let by = own.map(|l| l.by.desc.map_or((false, l.ino), |d| (true, d)));
            held.iter_mut().zip(by).map(|(to, by)| *to = by).count()
        });
        held[..len].sort_unstable();
        Self { held, len }
    }

    /// Whether one of them is on the file open as `file`: of a description
    /// its own, of the process any on that inode.
    fn has(&self, file: &ViewFd) -> bool {
        let held = &self.held[..self.len];
        self.len > 0
            && file.read(|t, fd| {
                t.lockable(fd).is_ok_and(|(d, ino)| {
                    held.binary_search(&(true, d)).is_ok()
                        || held.binary_search(&(false, ino)).is_ok()
                })
            })
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Lock {
    ino: Ino,
    by: By,
    range: Range,
}

const _: () = assert!(size_of::<Lock>() as u64 <= LOCK_COST);

/// The locks of all cells on a volume's files.
#[derive(Debug, Clone, Default)]
pub(crate) struct Locks {
    held: Vec<Lock>,
    /// The cells that wait for a lock on an inode, or on any, and those to
    /// wake as soon as the volume's lock is let go, which has places for all
    /// that wait.
    waiting: Vec<(Option<Ino>, u32)>,
    woken: Vec<u32>,
    /// A bit for each of the volume's descriptions that may hold one, so
    /// that a close of another looks through none.
    descs: Vec<u64>,
}

impl Locks {
    /// `flock` of `fd`, in the volume's tables `t` ([`Tables::flock`]).
    fn flock(&mut self, t: &Tables, fd: Fd, exclusive: Option<bool>, cell: u32) -> Result<()> {
        let (d, ino) = t.lockable(fd)?;
        let by = By {
            flock: true,
            ..Holder::Description.of((cell, 0), d)
        };
        let mut whole = Range {
            first: 0,
            last: LAST,
            exclusive: false,
        };
        let had = self.held.iter().find(|l| l.by == by);
        if had.is_some() && had.map(|l| l.range.exclusive) == exclusive {
            return Ok(());
        }
        self.relock(ino, by, whole, false)?;
        let Some(exclusive) = exclusive else {
            return Ok(());
        };
        whole.exclusive = exclusive;
        if excluding(&self.held, ino, by, whole).is_some() {
            return Err(Error::Again);
        }
        self.relock(ino, by, whole, true)
    }

    /// [`relock`], with those that wait for what it freed woken.
    fn relock(&mut self, ino: Ino, by: By, new: Range, take: bool) -> Result<()> {
        let desc = by.desc.filter(|_| take);
        if let Some(at) = desc.map(|d| d as usize / 64) {
            let more = (at + 1).saturating_sub(self.descs.len());
            let room = self.descs.try_reserve(more);
            room.map_err(|_| Error::NoLocks)?;
            self.descs.resize(self.descs.len() + more, 0);
        }
        let freed = relock(&mut self.held, true, ino, by, new, take, VOLUME_LOCKS_MAX)?;
        if let Some(d) = desc {
            self.descs[d as usize / 64] |= 1 << (d % 64);
        }
        if freed {
            wake(&mut self.waiting, &mut self.woken, |i| i == ino);
        }
        Ok(())
    }

    /// Description `d` closes: its locks go.
    pub(crate) fn close(&mut self, d: u32) {
        let bits = self.descs.get(d as usize / 64);
        if bits.is_some_and(|bits| bits >> (d % 64) & 1 != 0) {
            self.leave(|l| l.by.desc == Some(d));
            self.descs[d as usize / 64] &= !(1 << (d % 64));
        }
    }

    /// Lets go the locks `gone` says, all that one description holds or none
    /// of it.
    fn leave(&mut self, gone: impl Fn(&Lock) -> bool) {
        // Those that stay first, the others by inode.
        let mut stay = 0;
        for at in 0..self.held.len() {
            if !gone(&self.held[at]) {
                self.held.swap(stay, at);
                stay += 1;
            }
        }
        if stay == self.held.len() {
            return;
        }
        self.held[stay..].sort_unstable_by_key(|l| l.ino);
        let Self {
            held,
            waiting,
            woken,
            descs,
        } = self;
        let left = &held[stay..];
        for d in left.iter().filter_map(|l| l.by.desc) {
            descs[d as usize / 64] &= !(1 << (d % 64));
        }
        wake(waiting, woken, |ino| {
            left.binary_search_by_key(&ino, |l| l.ino).is_ok()
        });
        self.held.truncate(stay);
        shorten(&mut self.held, true);
    }

    /// `done`, and if it is that another holds a lock on the file of `fd`,
    /// `cell` is woken once one is freed there.
    fn waits(&mut self, t: &Tables, fd: Fd, done: Result<()>, cell: Option<u32>) -> Result<()> {
        let (Err(Error::Again), Some(cell)) = (done, cell) else {
            return done;
        };
        let (_, ino) = t.lockable(fd)?;
        if let Some(w) = self.waiting.iter_mut().find(|w| w.1 == cell) {
            // It waits for two, or did for one until a signal: any will do.
            w.0 = w.0.filter(|&i| i == ino);
            return done;
        }
        if self.waiting.len() >= WAITS_MAX
            || self.waiting.try_reserve(1).is_err()
            || self.woken.try_reserve(self.waiting.len() + 1).is_err()
        {
            return Err(Error::NoLocks);
        }
        self.waiting.push((Some(ino), cell));
        done
    }

    /// Some of the cells to wake, 0 after the last: it is asked until there
    /// is none.
    pub(crate) fn take_woken(&mut self) -> [u32; 32] {
        let mut some = [0; 32];
        let first = self.woken.len().min(some.len());
        some.iter_mut()
            .zip(self.woken.drain(..first))
            .for_each(|(to, cell)| *to = cell);
        some
    }
}

/// The cells that wait for a lock on one of the inodes `freed` are to be
/// woken. Takes no memory: `woken` had places for them as they came.
fn wake(waiting: &mut Vec<(Option<Ino>, u32)>, woken: &mut Vec<u32>, freed: impl Fn(Ino) -> bool) {
    waiting.retain(|&(on, cell)| {
        let wakes = on.is_none_or(&freed);
        if wakes {
            woken.push(cell);
        }
        !wakes
    });
}

/// The first range in the file, of those `held`, that keeps `by` from
/// `range` of `ino`.
fn excluding(held: &[Lock], ino: Ino, by: By, range: Range) -> Option<&Lock> {
    let excluding = held.iter().filter(|l| {
        l.ino == ino
            && l.by != by
            && l.by.flock == by.flock
            && l.range.overlaps(&range)
            && (l.range.exclusive || range.exclusive)
    });
    excluding.min_by_key(|l| l.range.first)
}

fn held_on(held: &[Lock], ino: Ino, by: By, range: Range) -> Option<Held> {
    excluding(held, ino, by, range).map(|l| Held {
        holder: match l.by.desc {
            None => Holder::Process,
            Some(_) => Holder::Description,
        },
        elsewhere: l.by.cell != by.cell,
        range: l.range,
    })
}

/// Cuts `new` out of what `by` holds on `ino` and, if it is to `take` it,
/// puts it there, one with the ranges of its kind it touches. The cell's
/// ranges may be `most` then, and all of them [`VOLUME_ALL_MAX`] in a
/// `volume`. Returns whether others may have now what they could not.
fn relock(
    held: &mut Vec<Lock>,
    volume: bool,
    ino: Ino,
    by: By,
    new: Range,
    take: bool,
    most: usize,
) -> Result<bool> {
    let joins = |l: &Range| take && l.exclusive == new.exclusive && l.touches(&new);
    let mut whole = new;
    let had = held.len();
    let (mut count, mut others) = (had + usize::from(take), 0);
    for l in &*held {
        others += usize::from(l.by.cell != by.cell);
        if l.ino != ino || l.by != by {
            continue;
        }
        let r = &l.range;
        if joins(r) {
            whole.first = whole.first.min(r.first);
            whole.last = whole.last.max(r.last);
            count -= 1;
        } else if r.overlaps(&new) {
            count += usize::from(r.first < new.first) + usize::from(r.last > new.last);
            count -= 1;
        }
    }
    // Asked for before anything changes, and before the ranges are cut.
    let places = places(count, volume);
    let grows = count > had;
    let full = volume && count > VOLUME_ALL_MAX;
    if count - others > most
        || grows && full
        || grows && held.try_reserve_exact(places - had).is_err()
    {
        return Err(Error::NoLocks);
    }
    let (mut rest, mut freed) = (None, false);
    held.retain_mut(|l| {
        if l.ino != ino || l.by != by {
            return true;
        }
        let r = &mut l.range;
        if joins(r) {
            return false;
        }
        if !r.overlaps(&new) {
            return true;
        }
        freed |= r.exclusive || !take;
        let after = (r.last > new.last).then_some(Range {
            first: new.last + 1,
            ..*r
        });
        if r.first < new.first {
            r.last = new.first - 1;
            rest = after; // only one range goes past both ends
            true
        } else if let Some(after) = after {
            *r = after;
            true
        } else {
            false
        }
    });
    let taken = take.then_some(whole);
    for range in [rest, taken].into_iter().flatten() {
        held.push(Lock { ino, by, range });
    }
    shorten(held, volume);
    Ok(freed)
}

/// Places the list has for `len` ranges: in a `volume`, where each cell
/// counted all of its own, an eighth more, so that it grows seldom.
fn places(len: usize, volume: bool) -> usize {
    let spare = if volume { len / 8 } else { 0 };
    (len + spare).next_multiple_of(STEP)
}

/// Gives back places the list has too many: in a `volume`, where nobody
/// counts them, once half are, as it is copied under the volume's lock.
fn shorten(held: &mut Vec<Lock>, volume: bool) {
    let places = places(held.len(), volume);
    if held.capacity() > places << u32::from(volume) {
        // Without memory for a shorter list, this one stays.
        let mut shorter = Vec::new();
        if shorter.try_reserve_exact(places).is_ok() {
            shorter.append(held);
            *held = shorter;
        }
    }
}

impl Tables {
    /// Which process of its crew the cell's calls are by, in what holds a
    /// lock: 0 for the first, which may have locked before there were two.
    fn process(&self) -> u32 {
        match self.own.crew {
            1 => 0,
            n => n,
        }
    }

    /// The description of `fd` and its inode, if locks can be on it: a
    /// regular file or directory of these tables.
    fn lockable(&self, fd: Fd) -> Result<(u32, Ino)> {
        let d = self.description(fd)?;
        let desc = self.desc(fd)?;
        if desc.flags & O_PATH_FLAG != 0 {
            return Err(Error::BadFd);
        }
        match desc.target {
            Target::Inode(ino) => match self.inode(ino).node {
                Node::File(_) | Node::Stored(_) | Node::Dir { .. } => Ok((d, ino)),
                _ => Err(Error::Invalid),
            },
            Target::Revoked => Err(Error::Io),
            _ => Err(Error::Invalid),
        }
    }

    /// `flock`: the description of `fd` takes a lock, an exclusive one with
    /// `Some(true)`, or leaves its own (`None`). [`Error::Again`] if another
    /// description holds one that excludes it; the lock it had is gone then,
    /// as on Linux.
    /// `cell` is the cell's identifier; it may `wait` for the lock.
    pub fn flock(
        &mut self,
        fd: Fd,
        exclusive: Option<bool>,
        (cell, wait): (u32, bool),
    ) -> Result<()> {
        match self.locking(fd, cell)? {
            Some(file) => {
                file.locked = true;
                file.locks(|t, l, fd| {
                    t.disk_works()?;
                    let done = l.flock(t, fd, exclusive, cell);
                    l.waits(t, fd, done, wait.then_some(cell))
                })
            }
            None => self.flock_here(fd, exclusive),
        }
    }

    fn flock_here(&mut self, fd: Fd, exclusive: Option<bool>) -> Result<()> {
        let (d, ino) = self.lockable(fd)?;
        let bits = match exclusive {
            None => 0,
            Some(false) => SHARED,
            Some(true) => EXCLUSIVE,
        };
        let had = self.set_flock(d, 0);
        if had & !bits != 0 {
            self.changes += 1; // others may have it now
        }
        let excluded = match bits {
            0 => 0,
            SHARED => EXCLUSIVE,
            _ => FLOCK,
        };
        let on_it = |d: &&Desc| d.target == Target::Inode(ino) && d.flags & excluded != 0;
        if self.descs.iter().flatten().any(|d| on_it(&d)) {
            return Err(Error::Again);
        }
        self.set_flock(d, bits);
        Ok(())
    }

    /// Gives description `d` the `flock` bits `bits`; returns those it had.
    fn set_flock(&mut self, d: u32, bits: u32) -> u32 {
        let desc = self.descs[d as usize].as_mut();
        let flags = &mut desc.expect("descriptions in use").flags;
        let had = *flags & FLOCK;
        *flags = *flags & !FLOCK | bits;
        had
    }

    /// The range, first in the file, that keeps `holder` from locking `range`
    /// of the file of `fd` (`F_GETLK`).
    pub fn lock_on(&self, fd: Fd, holder: Holder, range: Range, cell: u32) -> Result<Option<Held>> {
        let process = self.process();
        match self.through(fd)? {
            Some(file) if !self.live(file.mount()).write => Err(Error::NoLocks),
            Some(file) => file.locks(|t, l, fd| {
                t.disk_works()?;
                let (d, ino) = t.lockable(fd)?;
                Ok(held_on(&l.held, ino, holder.of((cell, process), d), range))
            }),
            None => {
                let (d, ino) = self.lockable(fd)?;
                Ok(held_on(&self.locks, ino, holder.of((0, process), d), range))
            }
        }
    }

    /// `F_SETLK`: `holder` locks `range` of the file of `fd` in place of what
    /// it has there. [`Error::Again`] if another holder's lock excludes it.
    /// `cell` is the cell's identifier; it may `wait` for the lock.
    pub fn lock(
        &mut self,
        fd: Fd,
        holder: Holder,
        range: Range,
        (cell, wait): (u32, bool),
    ) -> Result<()> {
        // Read locks need a descriptor open for reading, write locks one
        // open for writing.
        let access = self.desc(fd)?.flags & 3;
        let refused = access == if range.exclusive { 0 } else { 1 };
        let process = self.process();
        match self.locking(fd, cell)? {
            _ if refused => Err(Error::BadFd),
            Some(file) => {
                file.locked |= holder == Holder::Description;
                file.locks(|t, l, fd| {
                    t.disk_works()?;
                    let (d, ino) = t.lockable(fd)?;
                    let by = holder.of((cell, process), d);
                    let done = match excluding(&l.held, ino, by, range) {
                        Some(_) => Err(Error::Again),
                        None => l.relock(ino, by, range, true),
                    };
                    l.waits(t, fd, done, wait.then_some(cell))
                })
            }
            None => {
                let (d, ino) = self.lockable(fd)?;
                let by = holder.of((0, process), d);
                match excluding(&self.locks, ino, by, range) {
                    Some(_) => Err(Error::Again),
                    None => self.relock(ino, by, range, true, LOCKS_MAX),
                }
            }
        }
    }

    /// [`relock`] of the cell's own files, with its threads told of what it
    /// freed.
    fn relock(&mut self, ino: Ino, by: By, new: Range, take: bool, most: usize) -> Result<()> {
        if relock(&mut self.locks, false, ino, by, new, take, most)? {
            self.changes += 1;
        }
        Ok(())
    }

    /// `F_UNLCK`: `holder` leaves what it locked of `range` of the file of
    /// `fd`. That may cut a lock in two, for which there has to be `room`.
    pub fn unlock(
        &mut self,
        fd: Fd,
        holder: Holder,
        range: Range,
        room: bool,
        cell: u32,
    ) -> Result<()> {
        let Some(file) = self.through(fd)? else {
            let most = if room { LOCKS_MAX } else { self.locks.len() };
            let ((d, ino), process) = (self.lockable(fd)?, self.process());
            return self.relock(ino, holder.of((0, process), d), range, false, most);
        };
        let (live, process) = (self.live(file.mount()), self.process());
        match live.locker {
            _ if !live.write => Err(Error::NoLocks),
            None => Ok(()), // it never had one there
            Some(_) => file.locks(|t, l, fd| {
                let (d, ino) = t.lockable(fd)?;
                l.relock(ino, holder.of((cell, process), d), range, false)
            }),
        }
    }

    /// The live-view file `fd` is open through, if it is, on which `cell`
    /// may have locks from now on. `NoLocks` through a read-only view.
    fn locking(&mut self, fd: Fd, cell: u32) -> Result<Option<&mut ViewFd>> {
        let Some(file) = self.through(fd)? else {
            return self.lockable(fd).map(|_| None);
        };
        let m = file.mount();
        let live = self.live_mut(m);
        if !live.write {
            return Err(Error::NoLocks);
        }
        if live.locker.is_none() {
            let volume = live.volume.clone();
            live.locker = Some(Locker { volume, cell });
        }
        self.through_mut(fd)
    }

    /// Kernel memory a call for a lock through `fd` may take: a `flock` one
    /// on the cell's own files none.
    pub fn lock_room(&self, fd: Fd, flock: bool) -> u64 {
        match self.through(fd) {
            Ok(Some(file)) => match self.live(file.mount()).locker {
                None => VOLUME_ROOM,
                Some(_) => 0,
            },
            _ if flock => 0,
            _ => LOCK_ROOM,
        }
    }

    /// Descriptor `fd` of description `d` is about to close: the process
    /// leaves its ranges on that file, as POSIX has it, and the description
    /// its locks if this is its `last`.
    #[cold]
    #[inline(never)]
    pub(crate) fn leave_locks(&mut self, d: u32, last: bool) {
        let desc = self.descs[d as usize].as_ref();
        let &Desc { target, flags, .. } = desc.expect("descriptions in use");
        let ino = match target {
            Target::Inode(ino) => ino,
            Target::View(slot) => return self.leave_view_locks(slot),
            _ => return,
        };
        let (had, process) = (self.locks.len(), self.process());
        self.locks.retain(|l| match l.by.desc {
            None => l.ino != ino || l.by.process != process,
            Some(by) => !last || by != d,
        });
        if self.locks.len() < had || last && flags & FLOCK != 0 {
            self.changes += 1;
        }
        shorten(&mut self.locks, false);
    }

    /// The cell closes a descriptor of the file open in live-view slot
    /// `slot`: its process leaves its ranges there. The description's own
    /// locks go as it closes in the volume.
    fn leave_view_locks(&self, slot: u32) {
        let Some(file) = self.views().and_then(|v| v.file(slot)) else {
            return;
        };
        let process = self.process();
        if let Some(Locker { cell, .. }) = self.live(file.mount()).locker {
            file.locks(|t, l, fd| {
                if let Ok((_, ino)) = t.lockable(fd) {
                    let by = Holder::Process.of((cell, process), 0);
                    l.leave(|l| l.ino == ino && l.by == by);
                }
            });
        }
    }

    /// Bytes the locked ranges count: the places the list has for them.
    /// Those in a volume the cells that hold them counted.
    pub(crate) fn locks_charged(&self) -> u64 {
        self.locks.len().next_multiple_of(STEP) as u64 * LOCK_COST
    }

    /// Bytes the cell counts for its locks in volumes.
    pub fn volume_locks_charged(&self) -> u64 {
        self.lockers().count() as u64 * VOLUME_ROOM
    }

    fn lockers(&self) -> impl Iterator<Item = (u32, u32)> {
        let mounts = self.views().map_or(&[][..], |v| &v.mounts);
        mounts.iter().enumerate().filter_map(|(m, x)| {
            let locker = x.as_ref()?.live.as_ref()?.locker.as_ref()?;
            Some((m as u32, locker.cell))
        })
    }

    /// Whether the cell may hold locks in a volume, which no other tables
    /// may hold with these.
    pub fn locks_volumes(&self) -> bool {
        self.lockers().next().is_some()
    }

    /// The cell lets go of its locks in the volume of live mount `volume`,
    /// or in all: what held one (design D5) fails with `Io` from now on, so
    /// that no program goes on as if it had it still.
    pub fn lose_locks(&mut self, volume: Option<u32>) {
        for m in 0..self.views().map_or(0, |v| v.mounts.len()) as u32 {
            let mounts = self.views.as_mut().map(|v| &mut v.mounts[m as usize]);
            let live = mounts.and_then(|x| x.as_mut()?.live.as_mut());
            let asked = volume.is_none_or(|v| v == m);
            if let Some(locker) = live.filter(|_| asked).and_then(|l| l.locker.take()) {
                let holds = Holds::of(locker.cell, &locker.volume);
                drop(locker);
                self.revoke(|_, f| f.mount() == m && holds.has(f));
            }
        }
    }

    /// In a copy of `source`: what holds a lock there fails with `Io`.
    pub(crate) fn revoke_locked(&mut self, source: &Tables) {
        for (m, cell) in source.lockers() {
            let holds = Holds::of(cell, &source.live(m).volume);
            let file = |slot| source.views().and_then(|v| v.file(slot));
            self.revoke(|slot, f| f.mount() == m && file(slot).is_some_and(|f| holds.has(f)));
        }
    }

    /// The offset of the description of `fd`, for a range that starts there.
    pub fn offset(&self, fd: Fd) -> Result<u64> {
        Ok(self.desc(fd)?.offset)
    }

    /// Whether locks are held on inode `ino`.
    pub(crate) fn is_locked(&self, ino: Ino) -> bool {
        let mut descs = self.descs.iter().flatten();
        self.locks.iter().any(|l| l.ino == ino)
            || descs.any(|d| d.target == Target::Inode(ino) && d.flags & FLOCK != 0)
    }

    /// Whether the `flock` bits of decoded descriptions are ones that
    /// [`flock`](Self::flock) could leave.
    pub(crate) fn check_flocks(&self) -> bool {
        // Of each inode, the bits seen, and whether an exclusive lock was.
        let mut seen = vec![0; self.inodes.len()];
        self.descs.iter().flatten().all(|d| {
            let bits = d.flags & FLOCK;
            let Target::Inode(ino) = d.target else {
                return bits == 0;
            };
            let Some(seen) = seen.get_mut(ino as usize) else {
                return bits == 0; // a device
            };
            let alone =
                bits != FLOCK && (bits != EXCLUSIVE || *seen == 0) && *seen & EXCLUSIVE == 0;
            *seen |= bits;
            bits == 0 || alone && matches!(self.inode(ino).node, Node::File(_) | Node::Dir { .. })
        })
    }
}
