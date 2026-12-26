//! Advisory file locks on a cell's own files (change `add-file-locks`):
//! `flock` locks, which are two bits of the description that holds them, and
//! byte ranges (`fcntl`), a list the files hold from the first one on.

use super::*;

/// Set in a description's flags while it holds a `flock` lock: a shared one
/// or an exclusive one, never both. Above every `open` flag, and in what a
/// snapshot holds of a description.
const SHARED: u32 = 1 << 28;
const EXCLUSIVE: u32 = 1 << 29;
pub(crate) const FLOCK: u32 = SHARED | EXCLUSIVE;

/// Ranges a cell may lock on its own files (design D3).
pub const LOCKS_MAX: usize = 1024;
/// Bytes a place in the list of locked ranges counts against the cell's
/// memory.
const LOCK_COST: u64 = 48;
/// Places the list grows by, and has at most without a range in them.
const STEP: usize = 16;
/// Bytes one more lock counts, with one it cuts in two.
pub const LOCK_ROOM: u64 = STEP as u64 * LOCK_COST;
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
    /// The process (`F_SETLK`), which today is the cell.
    Process,
    /// The description of the descriptor (`F_OFD_SETLK`).
    Description,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Lock {
    ino: Ino,
    /// The description that holds it; `None`: the process.
    by: Option<u32>,
    range: Range,
}

const _: () = assert!(size_of::<Lock>() as u64 <= LOCK_COST);

impl Tables {
    /// The description of `fd` and its inode, if locks can be on it: a
    /// regular file or directory of the cell's own.
    fn lockable(&self, fd: Fd) -> Result<(u32, Ino)> {
        let d = self.description(fd)?;
        let desc = self.desc(fd)?;
        if desc.flags & O_PATH_FLAG != 0 {
            return Err(Error::BadFd);
        }
        match desc.target {
            Target::Inode(ino) => match self.inode(ino).node {
                Node::File(_) | Node::Dir { .. } => Ok((d, ino)),
                _ => Err(Error::Invalid),
            },
            // Locks between cells are a change of their own.
            Target::View(_) => Err(Error::NoLocks),
            Target::Revoked => Err(Error::Io),
            _ => Err(Error::Invalid),
        }
    }

    /// `flock`: the description of `fd` takes a lock, an exclusive one with
    /// `Some(true)`, or leaves its own (`None`). [`Error::Again`] if another
    /// description holds one that excludes it; the lock it had is gone then,
    /// as on Linux.
    pub fn flock(&mut self, fd: Fd, exclusive: Option<bool>) -> Result<()> {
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
    pub fn lock_on(&self, fd: Fd, holder: Holder, range: Range) -> Result<Option<(Holder, Range)>> {
        let (d, ino) = self.lockable(fd)?;
        let by = (holder == Holder::Description).then_some(d);
        Ok(self.excluding(ino, by, range).map(|l| {
            let holder = match l.by {
                None => Holder::Process,
                Some(_) => Holder::Description,
            };
            (holder, l.range)
        }))
    }

    fn excluding(&self, ino: Ino, by: Option<u32>, range: Range) -> Option<&Lock> {
        let excluding = self.locks.iter().filter(|l| {
            l.ino == ino
                && l.by != by
                && l.range.overlaps(&range)
                && (l.range.exclusive || range.exclusive)
        });
        excluding.min_by_key(|l| l.range.first)
    }

    /// `F_SETLK`: `holder` locks `range` of the file of `fd` in place of what
    /// it has there. [`Error::Again`] if another holder's lock excludes it.
    pub fn lock(&mut self, fd: Fd, holder: Holder, range: Range) -> Result<()> {
        let (d, ino) = self.lockable(fd)?;
        // Read locks need a descriptor open for reading, write locks one
        // open for writing.
        let access = self.desc(fd)?.flags & 3;
        if access == if range.exclusive { 0 } else { 1 } {
            return Err(Error::BadFd);
        }
        let by = (holder == Holder::Description).then_some(d);
        if self.excluding(ino, by, range).is_some() {
            return Err(Error::Again);
        }
        self.relock(ino, by, range, true, LOCKS_MAX)
    }

    /// `F_UNLCK`: `holder` leaves what it locked of `range` of the file of
    /// `fd`. That may cut a lock in two, for which there has to be `room`.
    pub fn unlock(&mut self, fd: Fd, holder: Holder, range: Range, room: bool) -> Result<()> {
        let (d, ino) = self.lockable(fd)?;
        let by = (holder == Holder::Description).then_some(d);
        let most = if room { LOCKS_MAX } else { self.locks.len() };
        self.relock(ino, by, range, false, most)
    }

    /// Cuts `new` out of what `by` holds on `ino` and, if it is to `take` it,
    /// puts it there, one with the ranges of its kind it touches. All ranges
    /// may be `most` then.
    fn relock(
        &mut self,
        ino: Ino,
        by: Option<u32>,
        new: Range,
        take: bool,
        most: usize,
    ) -> Result<()> {
        let joins = |l: &Range| take && l.exclusive == new.exclusive && l.touches(&new);
        let mut whole = new;
        let mut count = self.locks.len() + usize::from(take);
        for l in self.locks.iter().filter(|l| l.ino == ino && l.by == by) {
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
        let (held, places) = (self.locks.len(), count.next_multiple_of(STEP));
        let grows = count > held;
        if count > most || grows && self.locks.try_reserve_exact(places - held).is_err() {
            return Err(Error::NoLocks);
        }
        let (mut rest, mut freed) = (None, false);
        self.locks.retain_mut(|l| {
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
            self.locks.push(Lock { ino, by, range });
        }
        self.locks_freed(freed);
        Ok(())
    }

    /// Descriptor `fd` of description `d` is about to close: the process
    /// leaves its ranges on that file, as POSIX has it, and the description
    /// its locks if this is its `last`.
    #[cold]
    #[inline(never)]
    pub(crate) fn leave_locks(&mut self, d: u32, last: bool) {
        let Some(&Desc {
            target: Target::Inode(ino),
            flags,
            ..
        }) = self.descs[d as usize].as_ref()
        else {
            return;
        };
        let before = self.locks.len();
        self.locks.retain(|l| match l.by {
            None => l.ino != ino,
            Some(by) => !last || by != d,
        });
        self.locks_freed(self.locks.len() < before || last && flags & FLOCK != 0);
    }

    /// Locks may have been `freed`: threads that wait for one look again.
    fn locks_freed(&mut self, freed: bool) {
        self.changes += u64::from(freed);
        let places = self.locks.len().next_multiple_of(STEP);
        if self.locks.capacity() > places {
            // Without memory for a shorter list, this one stays.
            let mut shorter = Vec::new();
            if shorter.try_reserve_exact(places).is_ok() {
                shorter.append(&mut self.locks);
                self.locks = shorter;
            }
        }
    }

    /// Bytes the locked ranges count: the places the list has for them.
    pub(crate) fn locks_charged(&self) -> u64 {
        self.locks.len().next_multiple_of(STEP) as u64 * LOCK_COST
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
