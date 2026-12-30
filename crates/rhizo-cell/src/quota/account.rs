//! The memory of a crew (design D5 of `add-cell-processes`): one count and
//! one limit for all its processes, which take and give back on several CPUs.
//!
//! A frame counts once, however many of the processes map it, from when one
//! takes it to when the last mapping of it goes. What the limit leaves is
//! set aside in [`RESERVE`], as a [`Meter`](super::Meter)'s is, and never
//! less than that: frames leave the count's room before they leave the
//! reserve, and come back to the reserve first.

use super::{FRAME_SIZE, Quota, RESERVE, Reserve, held};
use core::sync::atomic::{AtomicU64, Ordering};

/// The account of a crew. Its processes' meters lead to it, and count
/// nothing themselves.
#[derive(Debug)]
pub struct Account {
    /// Frames used (the low half), those of `bytes` among them, and the
    /// limit: one word, so that no process passes a limit that is moving,
    /// nor two of them the last frame of it.
    word: AtomicU64,
    /// Bytes of kernel memory counted: their whole frames are used.
    bytes: AtomicU64,
    /// Those of `bytes` for queues, which are taken only as they fill: they
    /// stay set aside.
    queues: AtomicU64,
}

const HALF: u32 = u32::BITS;

fn word(used: u64, limit: u64) -> u64 {
    used | limit << HALF
}

fn halves(word: u64) -> (u64, u64) {
    (word & u64::from(u32::MAX), word >> HALF)
}

/// Frames that `bytes` of kernel memory count.
fn frames(bytes: u64) -> u64 {
    bytes.div_ceil(FRAME_SIZE)
}

impl Account {
    /// An account of `used` frames, `bytes` of kernel memory and `queues` of
    /// queues among them, and a limit, for all of which the [`RESERVE`] is
    /// right already. `None` without a limit, or with one of 16 TiB or more.
    pub(super) fn new(used: u64, limit: u64, bytes: u64, queues: u64) -> Option<Self> {
        let fits = limit < Quota::NONE.frames() && limit.max(used) <= u32::MAX.into();
        fits.then(|| Self {
            word: AtomicU64::new(word(used, limit)),
            bytes: AtomicU64::new(bytes),
            queues: AtomicU64::new(queues),
        })
    }

    /// Frames used, and the limit.
    pub fn frames(&self) -> (u64, u64) {
        halves(self.word.load(Ordering::Relaxed))
    }

    /// Bytes of kernel memory counted, and those of them for queues.
    pub fn bytes(&self) -> (u64, u64) {
        let queues = self.queues.load(Ordering::Relaxed);
        (self.bytes.load(Ordering::Relaxed), queues)
    }

    /// Changes both halves to what `to` makes of them, unless it says no.
    /// Returns those there were.
    fn change(&self, to: impl Fn(u64, u64) -> Option<(u64, u64)>) -> Option<(u64, u64)> {
        let to = |was| {
            let (used, limit) = halves(was);
            to(used, limit).map(|(used, limit)| word(used, limit))
        };
        let was = (self.word).fetch_update(Ordering::AcqRel, Ordering::Acquire, to);
        was.ok().map(halves)
    }

    /// Counts `count` frames that a process is to take next out of the
    /// [`RESERVE`]; `false`, counting nothing, past the limit.
    pub fn take(&self, count: u64) -> bool {
        let more = |used: u64, limit| {
            let used = used.checked_add(count)?;
            (used <= limit).then_some((used, limit))
        };
        self.change(more).is_some()
    }

    /// Those frames were not there to take.
    pub fn untake(&self, count: u64) {
        let less = |used: u64, limit| Some((used - count, limit));
        if let Some((used, limit)) = self.change(less) {
            let back = held(used - count, limit) - held(used, limit);
            RESERVE.shift(count, back);
        }
    }

    /// Counts `count` frames fewer, which are free again: in the step that
    /// frees them, so that they are set aside before any other takes them.
    pub fn give_back(&self, count: u64) {
        loop {
            let was = self.word.load(Ordering::Acquire);
            let (used, limit) = halves(was);
            let back = held(used - count, limit) - held(used, limit);
            RESERVE.shift(0, back);
            let now = word(used - count, limit);
            let order = (Ordering::AcqRel, Ordering::Relaxed);
            if (self.word.compare_exchange(was, now, order.0, order.1)).is_ok() {
                return;
            }
            RESERVE.shift(back, 0);
        }
    }

    /// Counts `more` bytes of kernel memory; `false`, counting nothing, past
    /// the limit. Beside another process that counts or gives back at the
    /// same moment, it may be told so up to what that one counts too early.
    pub fn charge(&self, more: u64) -> bool {
        self.count(more, 0).is_some()
    }

    fn count(&self, more: u64, own: u64) -> Option<u64> {
        loop {
            let was = self.bytes.load(Ordering::Acquire);
            let now = was.checked_add(more)?;
            let count = frames(now) - frames(was);
            if !self.take(count) {
                return None;
            }
            let order = (Ordering::AcqRel, Ordering::Relaxed);
            if (self.bytes.compare_exchange(was, now, order.0, order.1)).is_ok() {
                let own = count.min(own);
                RESERVE.add(-Reserve::with_own(count, own));
                return Some(own);
            }
            self.untake(count);
        }
    }

    /// [`charge`](Self::charge) of `bytes` for which `own` frames of what the
    /// limit leaves are [held](Reserve::with_own), as
    /// [`Meter::charge_own`](super::Meter::charge_own) does.
    pub fn charge_own(&self, bytes: u64, own: u64) -> Option<u64> {
        self.count(bytes, own)
    }

    /// Counts `more` bytes the crew holds already, whatever the limit: past
    /// it, it keeps them and takes nothing more.
    #[cold]
    #[inline(never)]
    pub fn bring(&self, more: u64) {
        let was = self.bytes.fetch_add(more, Ordering::AcqRel);
        let count = frames(was + more) - frames(was);
        let more = |used, limit| Some((used + count, limit));
        if let Some((used, limit)) = self.change(more) {
            RESERVE.shift(held(used, limit), held(used + count, limit));
        }
    }

    /// [`bring`](Self::bring) of `more`, of which `queues` are for queues.
    #[cold]
    #[inline(never)]
    pub fn bring_queues(&self, more: u64, queues: u64) {
        self.move_queues(queues as i64); // set aside before the count takes them out
        self.bring(more);
    }

    /// Counts `less` bytes of kernel memory fewer, which are free again:
    /// never more than were counted, nor any of the queues'.
    pub fn credit(&self, less: u64) {
        self.credit_beside(less, self.queues.load(Ordering::Acquire));
    }

    fn credit_beside(&self, less: u64, queues: u64) {
        let left = |was: u64| was.saturating_sub(less).max(queues.min(was));
        let to = |was| Some(left(was));
        let was = (self.bytes).fetch_update(Ordering::AcqRel, Ordering::Acquire, to);
        if let Ok(was) = was {
            self.give_back(frames(was) - frames(left(was)));
        }
    }

    /// Counts `heap` bytes more, or fewer, and `queues` of them for queues,
    /// as [`Meter::recount`](super::Meter::recount) does.
    pub fn recount(&self, heap: i64, queues: i64) -> bool {
        // Set aside for the queues before the count takes them out, and until
        // it has put them back.
        if queues > 0 {
            self.move_queues(queues);
        }
        let counted = heap <= 0 || self.charge(heap as u64);
        if heap < 0 {
            let left = self.queues.load(Ordering::Acquire);
            let left = left.saturating_add_signed(queues.min(0));
            self.credit_beside(heap.unsigned_abs(), left);
        }
        if counted == (queues < 0) {
            self.move_queues(queues.min(-queues));
        }
        counted
    }

    fn move_queues(&self, more: i64) {
        let was = self.queues.fetch_add(more as u64, Ordering::AcqRel);
        let now = was.wrapping_add_signed(more);
        RESERVE.add(Reserve::queued(frames(now) as i64 - frames(was) as i64));
    }

    /// Sets the limit in frames, and what is set aside with it; `false`,
    /// changing nothing, if more are used, or for no limit.
    pub fn set_limit(&self, limit: u64) -> bool {
        // Set aside before a process may count on them.
        let up = limit.saturating_sub(self.frames().1);
        if limit > u32::MAX.into() {
            return false;
        }
        RESERVE.hold(up);
        let moved = self.move_limit(limit);
        RESERVE.add(moved.unwrap_or(0) - up as i64);
        moved.is_some()
    }

    /// Sets the limit in frames, and returns by how much what is set aside
    /// changes, for the caller to [add](Reserve::add): with another holder's
    /// part, as the limit goes to a cell below the lead or comes back from
    /// one. What a higher limit adds is set aside before the call. `None`,
    /// changing nothing, if it is no higher and more frames are used.
    #[must_use]
    pub fn move_limit(&self, limit: u64) -> Option<i64> {
        let fits = |used, was| {
            let fits = (used <= limit || limit > was) && limit <= u32::MAX.into();
            fits.then_some((used, limit))
        };
        let (used, was) = self.change(fits)?;
        Some(held(used, limit) as i64 - held(used, was) as i64)
    }

    /// Lowers the limit by what it leaves, `most` frames at most, and returns
    /// by how many: they stay set aside, as another holder's.
    #[must_use]
    pub fn lend(&self, most: u64) -> u64 {
        let of = |used: u64, limit: u64| limit.saturating_sub(used).min(most);
        let was = self.change(|used, limit| Some((used, limit - of(used, limit))));
        was.map_or(0, |(used, limit)| of(used, limit))
    }

    /// The frames used, the limit, the bytes counted and those of them for
    /// queues, which are another's to count from now on: what is set aside
    /// stays.
    pub(super) fn close(self) -> (u64, u64, u64, u64) {
        let (used, limit) = halves(self.word.swap(0, Ordering::AcqRel));
        let bytes = self.bytes.swap(0, Ordering::Relaxed);
        (used, limit, bytes, self.queues.swap(0, Ordering::Relaxed))
    }

    /// The crew has ended: its processes gave back what they had. Returns its
    /// limit, all of it still set aside, for the caller to give back in the
    /// step in which its parent gets it. The account counts nothing and has
    /// no limit left.
    #[must_use]
    pub fn end(&self) -> u64 {
        let (used, limit) = halves(self.word.swap(0, Ordering::AcqRel));
        RESERVE.shift(held(used, limit), limit);
        self.bytes.store(0, Ordering::Relaxed);
        self.move_queues(-(self.queues.load(Ordering::Relaxed) as i64));
        limit
    }
}

impl Drop for Account {
    /// What no meter ended goes back to the kernel.
    fn drop(&mut self) {
        RESERVE.release(self.end());
    }
}
