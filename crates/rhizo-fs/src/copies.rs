//! Copies of what a cell shares with its forks (change
//! `bound-file-copies`). A fork shares its source's tables, directories,
//! files and pipes, and copies one at its first change. A copy is as large
//! as the cell made it, so the kernel is asked for its memory first: an
//! operation says what it would copy before it changes anything.

use super::*;
use alloc::collections::VecDeque;
use core::any::Any;
use core::cell::Cell;
use core::sync::atomic::{Ordering, fence};

/// The file system and open descriptors of one cell: its [`Tables`], shared
/// with the cell's forks (and with every cell spawned without files) until
/// one of them changes something. A clone costs one reference count; the
/// first change after it copies the tables (not the file data).
#[derive(Debug)]
pub struct Fs {
    pub(crate) tables: Arc<Tables>,
    /// Whether the tables may be shared: [`OWN`], [`SOURCE`] or [`COPY`].
    /// And [`LIMITS`] set while they may be, which would have to be copied
    /// to hold them: the tables take them once its own. All in a word,
    /// moved together with the pointer beside it, as every cell holds one.
    shared: Cell<u64>,
    /// What the cell counts for others that hold what it copied
    /// ([`lend`](Self::lend)), and the edges it was told of; its forks have
    /// their own.
    pub(crate) lent: Option<Box<Lent>>,
    /// The program's file while the tables may be shared, as [`LIMITS`]:
    /// a cell started from files many share copies none of them. [`ROOT`]:
    /// none waits, and [`NO_PROGRAM`]: the cell has none, whatever the one
    /// it is a copy of has.
    pub(crate) program: Ino,
}

/// Something of the cell's files that other cells may hold too.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Held {
    Tables,
    Inode(Ino),
    Object(u32),
}

/// What a cell with a memory limit counts because it copied what others
/// still hold: one side holds the old one and the other the copy, and only
/// one of them is counted as part of the cell's files.
#[derive(Debug, Default)]
pub(crate) struct Lent {
    /// The old ones, while others hold them, in parts: these of
    /// [`PART`](Self::PART), and the last. No step copies all of them, and a
    /// look goes on where the last one stopped, at the first part.
    full: VecDeque<Vec<Old>>,
    last: Vec<Old>,
    /// The bytes counted for all of them.
    bytes: u64,
    /// How many are certain: the rest is what the operation that has room
    /// may copy.
    sure: usize,
    /// How many there may be before those let go of are looked for.
    most: usize,
    /// No part of that, but beside the tables too: the edge-triggered entries
    /// that were reported (module `edges`). A field of [`Fs`] would move what
    /// every cell has in its first cache lines.
    pub(crate) reported: edges::Reported,
}

/// An old one, and the bytes counted for it.
pub(crate) type Old = (Held, Weak<dyn Any + Send + Sync>, u64);

impl Lent {
    const PART: usize = 256;
    /// How many one look takes: on a cell at its limit, at each call that
    /// wants memory, it stays under a millisecond.
    const LOOK: usize = 64 * Self::PART;
    /// Kernel memory each takes in the list, twice its size: with what the
    /// parts before it counted too much, a new part is counted already.
    const COST: u64 = 64;

    /// What counts of a copy that takes `rest` besides what its names count:
    /// no less than the old record, which stays until the cell looks. If the
    /// names count it all, nothing is lent and nothing stays.
    fn counts(rest: u64) -> u64 {
        match rest {
            0 => 0,
            rest => rest.max(RECORD) + Self::COST,
        }
    }

    fn len(&self) -> usize {
        self.full.len() * Self::PART + self.last.len()
    }

    fn part(&mut self, i: usize) -> &mut Vec<Old> {
        self.full.get_mut(i).unwrap_or(&mut self.last)
    }

    fn push(&mut self, old: Old) {
        self.bytes += old.2;
        if self.last.len() == Self::PART {
            let next = Vec::with_capacity(Self::PART);
            self.full
                .push_back(core::mem::replace(&mut self.last, next));
        }
        self.last.push(old);
    }

    /// Removes the one at `at`, whose place the last takes; its bytes.
    fn remove(&mut self, at: usize) -> u64 {
        let end = self.len() - 1;
        let Some(mut old) = self.last.pop() else {
            return 0;
        };
        if at < end {
            core::mem::swap(&mut old, &mut self.part(at / Self::PART)[at % Self::PART]);
        }
        if self.last.is_empty()
            && let Some(part) = self.full.pop_back()
        {
            self.last = part;
        }
        self.bytes -= old.2;
        old.2
    }

    /// Looks through the first parts, which then are the last, for those
    /// nobody holds any more; their bytes.
    fn look(&mut self) -> u64 {
        let before = self.bytes;
        let mut held = |(_, old, bytes): &Old| {
            let held = old.strong_count() > 0;
            self.bytes -= if held { 0 } else { *bytes };
            held
        };
        for _ in 0..(self.full.len() + 1).min(Self::LOOK / Self::PART) {
            let Some(mut part) = self.full.pop_front() else {
                self.last.retain(&mut held);
                break;
            };
            part.retain(&mut held);
            let moved = part.len().min(Self::PART - self.last.len());
            self.last.extend(part.drain(part.len() - moved..));
            if !part.is_empty() {
                self.full
                    .push_back(core::mem::replace(&mut self.last, part));
            }
        }
        before - self.bytes
    }
}

/// Which inodes, and then which objects, a cell got from a template or shares
/// with one, a bit each, until it copies them: what it counts then counts
/// until it ends (change `count-until-the-end`).
#[derive(Debug, Clone)]
pub(crate) struct Inherited {
    bits: Vec<u64>,
    inodes: usize,
}

impl Inherited {
    /// Bytes it takes for all of `t`.
    fn size(t: &Tables) -> u64 {
        let words = (t.inodes.len() + t.objects.len()).div_ceil(64);
        (size_of::<Self>() + words * size_of::<u64>()) as u64
    }

    fn all(t: &Tables) -> Option<Box<Self>> {
        let (inodes, all) = (t.inodes.len(), t.inodes.len() + t.objects.len());
        let mut bits = alloc::vec![u64::MAX; all.div_ceil(64)];
        if let Some(last) = bits.last_mut() {
            *last >>= (64 - all % 64) % 64;
        }
        Some(Box::new(Self { bits, inodes }))
    }

    /// Whether others hold each inode, and then each object, of `t`; not those
    /// of `base`, which stay for good, so what a change of them counts does too.
    fn shared<'a>(t: &'a Tables, base: &'a Tables) -> impl Iterator<Item = bool> + 'a {
        fn shared<T>(
            all: &[Option<Arc<T>>],
            base: &[Option<Arc<T>>],
        ) -> impl Iterator<Item = bool> {
            all.iter().enumerate().map(|(at, slot)| {
                let stays = |held| matches!(base.get(at), Some(Some(b)) if Arc::ptr_eq(b, held));
                slot.as_ref()
                    .is_some_and(|held| Arc::strong_count(held) > 1 && !stays(held))
            })
        }
        let inodes = shared(&t.inodes, &base.inodes);
        inodes.chain(shared(&t.objects, &base.objects))
    }

    /// What others hold of `t`, but for what `base` has.
    fn held(t: &Tables, base: &Tables) -> Option<Box<Self>> {
        let inodes = t.inodes.len();
        let mut bits = alloc::vec![0; (inodes + t.objects.len()).div_ceil(64)];
        for (at, held) in Self::shared(t, base).enumerate() {
            bits[at / 64] |= u64::from(held) << (at % 64);
        }
        Some(Box::new(Self { bits, inodes }))
    }

    /// Whether `held` was one of them, which it is no more.
    fn take(&mut self, held: Held) -> bool {
        let at = match held {
            Held::Inode(i) if (i as usize) < self.inodes => i as usize,
            Held::Object(i) => self.inodes + i as usize,
            _ => return false,
        };
        let Some(word) = self.bits.get_mut(at / 64) else {
            return false;
        };
        let was = *word;
        *word &= !(1 << (at % 64));
        was != *word
    }
}

/// See [`Fs::program`].
pub(crate) const NO_PROGRAM: Ino = Ino::MAX;

/// Its tables are its own.
const OWN: u64 = 0;
/// Copies were made of it since.
const SOURCE: u64 = 1;
/// It is a copy that has not asked for tables of its own yet. Holds
/// [`SOURCE`]'s bit: a copy of it leaves it one.
const COPY: u64 = 3;
/// Limits wait beside the tables: descriptors ([`FD_MAX`] at most) from bit
/// 16, sockets from bit 32.
const LIMITS: u64 = 4;
/// It is a template or shares its tables with one, and has not noted yet in
/// tables of its own what is [`Inherited`].
const INHERITS: u64 = 8;
/// It is a copy that counts the blocks its source counts ([`counted`]).
const AS_SOURCE: u64 = 16;

/// Memory an operation needs to change what other cells share.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Copies {
    /// Bytes it copies.
    pub bytes: u64,
    /// Bytes of inherited names to count against the cell's memory: those
    /// of the directories it changes, or what is left of all of them.
    pub names: u64,
    /// How many of `bytes` the room a memory limit leaves may pay for
    /// without counting them: a longer block list, whose slots count as they
    /// are used, 1 KB of a directory in another cell's volume, or a record
    /// that [moves](Holders::Lender), as its old place counts for its lender.
    pub list: u64,
    /// How many of `bytes` a memory limit counts, as far as it leaves room,
    /// until nobody else holds what is copied ([`Fs::lend`]).
    pub lent: u64,
    /// How many of `bytes` are the longer buffer of a pipe, counted against
    /// the cell's memory with the pipe.
    pub queue: u64,
}

impl Copies {
    pub(crate) const NONE: Self = Self {
        bytes: 0,
        names: 0,
        list: 0,
        lent: 0,
        queue: 0,
    };

    /// The bytes a cell pays for whose memory limit leaves `left`: those it
    /// counts, and those of [`list`](Self::list).
    pub fn paid(&self, left: u64) -> (u64, u64) {
        let left = left.saturating_sub(self.names);
        // Too little for a place in the list pays for none.
        let lent = match self.lent.min(left) {
            ..Lent::COST => 0,
            lent => lent,
        };
        (self.names + lent, self.list.min(left - lent))
    }

    /// [`paid`](Self::paid), and of [`bytes`](Self::bytes) those that come
    /// out of what the cell's limit leaves, and out of what is kept for its
    /// queues.
    pub fn paid_of(&self, left: u64) -> ((u64, u64), u64, u64) {
        let (counted, list) = self.paid(left);
        let own = (counted + list).min(self.bytes);
        ((counted, list), own, self.queue.min(self.bytes - own))
    }
}

/// The [`LIMITS`] in `shared`, if any wait there.
fn waiting(shared: u64) -> Option<(usize, usize)> {
    let files = shared >> 16 & 0xffff;
    (shared & LIMITS != 0).then_some((files as usize, (shared >> 32) as usize))
}

impl Clone for Fs {
    fn clone(&self) -> Self {
        // A copy not changed yet still has its inherited names to count.
        self.shared.set(self.shared.get() | SOURCE);
        // Locks in a volume stay with the cell that took them: its copy has
        // tables of its own, for which its views have the kernel set memory
        // aside.
        let tables = match self.tables.locks_volumes() {
            false => self.tables.clone(),
            true => {
                let mut tables = Tables::clone(&self.tables);
                tables.revoke_locked(&self.tables);
                Arc::new(tables)
            }
        };
        Self {
            tables,
            shared: Cell::new(self.shared.get() & !AS_SOURCE | COPY),
            lent: None,
            program: self.program,
        }
    }
}

impl Fs {
    /// An empty tree (`/`) with descriptors 0–2 on the console.
    pub fn new() -> Self {
        Self::of(Tables::new())
    }

    pub(crate) fn copy_of(tables: &Arc<Tables>) -> Self {
        Self {
            tables: tables.clone(),
            shared: Cell::new(COPY),
            lent: None,
            program: ROOT,
        }
    }

    pub(crate) fn of(tables: Tables) -> Self {
        Self {
            tables: Arc::new(tables),
            shared: Cell::new(OWN),
            lent: None,
            program: ROOT,
        }
    }

    /// Sets the cell's quotas on descriptors and sockets
    /// ([`Tables::set_limits`]). Copies nothing.
    pub fn set_limits(&mut self, files: usize, sockets: usize) {
        match self.is_shared() {
            true => {
                let sockets = u32::try_from(sockets).unwrap_or(u32::MAX);
                let limits = (files.min(FD_MAX) as u64) << 16 | u64::from(sockets) << 32;
                let kept = self.shared.get() & (COPY | INHERITS | AS_SOURCE);
                self.shared.set(kept | LIMITS | limits);
            }
            false => Arc::make_mut(&mut self.tables).set_limits(files, sockets),
        }
    }

    /// The limits [`set_limits`](Self::set_limits) set
    /// ([`Tables::limits`]).
    pub fn limits(&self) -> (usize, usize) {
        waiting(self.shared.get()).unwrap_or_else(|| self.tables.limits())
    }

    /// Sockets the cell may still open ([`Tables::sockets_left`]).
    pub fn sockets_left(&self) -> usize {
        let (_, sockets) = self.limits();
        sockets.saturating_sub(self.tables.socket_count() as usize)
    }

    /// Whether `self` and `other` share their tables (nothing changed since
    /// one was cloned from the other).
    pub fn shares_with(&self, other: &Fs) -> bool {
        Arc::ptr_eq(&self.tables, &other.tables)
    }

    /// Whether [`own`](Self::own) is to be called before a cell changes its
    /// files or descriptors: it was cloned, or is a clone.
    #[inline]
    pub fn is_shared(&self) -> bool {
        self.shared.get() & COPY != OWN
    }

    /// Which tables these are: two that differ are different copies.
    #[cfg(debug_assertions)]
    pub fn tables(&self) -> *const Tables {
        Arc::as_ptr(&self.tables)
    }

    /// Bytes [`own`](Self::own) copies, 0 if nothing shares the tables now,
    /// and bytes of tables this cell has not counted against its memory.
    pub fn own_cost(&self) -> (u64, u64) {
        let mut size = self.tables.size();
        let mut bits = 0;
        if self.shared.get() & INHERITS != 0 {
            bits = Inherited::size(&self.tables);
            size = size - self.tables.inherited_bytes() + bits;
        }
        let copied = match holders(&self.tables) {
            Holders::Us => bits,
            Holders::Lender => size_of::<Tables>() as u64 + COUNTS + bits,
            Holders::Others => size + self.tables.volumes_cost(),
        };
        (copied, size.saturating_sub(self.own_bytes()))
    }

    /// Bytes of these tables counted against this cell's memory
    /// ([`own_cost`](Self::own_cost)).
    pub fn own_bytes(&self) -> u64 {
        match self.shared.get() & COPY {
            COPY => 0, // by its source
            _ => self.tables.own_bytes,
        }
    }

    /// Takes the tables of restored files as counted; returns the bytes to
    /// count, 0 if they are shared (its first change counts them) or were
    /// counted before.
    pub fn count_tables(&mut self) -> u64 {
        if self.is_shared() || self.tables.own_bytes != 0 {
            return 0;
        }
        let size = self.tables.size();
        self.own_bytes = size;
        size
    }

    /// Has `count` count what these tables, the cell's own, take and it has
    /// not counted, as a change does once a copy shared them; whether it did.
    pub fn count_own(&mut self, count: impl FnOnce(u64) -> bool) -> bool {
        debug_assert!(!self.is_shared());
        let size = self.tables.size();
        let counted = count(size.saturating_sub(self.tables.own_bytes));
        if counted {
            self.own_bytes = self.tables.own_bytes.max(size);
        }
        counted
    }

    /// Bytes of names this cell holds and has not counted against its
    /// memory, which [`set_uncounted`](Self::set_uncounted) gives its files
    /// again once restored in place.
    pub fn uncounted(&self) -> u64 {
        match self.shared.get() & COPY {
            COPY => self.names,
            _ => self.owed,
        }
    }

    /// Takes `bytes` of the names of restored files as not counted yet: a
    /// change to a directory counts its names first, as before the suspend.
    /// Files that share their tables count all their names then, and stay so.
    pub fn set_uncounted(&mut self, bytes: u64) {
        if !self.is_shared() {
            self.owed = bytes.min(self.names);
        }
    }

    /// Makes the tables this cell's own. From then on, an operation that
    /// would copy anything else other cells share fails with
    /// [`Error::NoMemory`] unless [`grant`](Tables::grant) gave it room.
    pub fn own(&mut self) {
        let was = self.shared.replace(OWN);
        let t = Arc::make_mut(&mut self.tables);
        if was & COPY == COPY {
            (t.owed, t.own_bytes) = (t.names, 0);
            if was & AS_SOURCE == 0 {
                t.count_none();
            }
            for volume in t.alone_volumes() {
                volume.count_none();
            }
        }
        t.own_bytes = t.own_bytes.max(t.size());
        t.own.room = 0;
        if let Some((files, sockets)) = waiting(was) {
            t.set_limits(files, sockets);
        }
        if self.program != ROOT {
            // One its source held, with no name any more, stays counted for
            // this cell until it ends.
            t.own.program = Some(self.program).filter(|&p| p != NO_PROGRAM);
            self.program = ROOT;
        }
        if was & INHERITS != 0 {
            t.inherited = Inherited::all(t);
            t.own_bytes = t.own_bytes.max(t.size());
        }
    }

    /// Whether it is a copy that has no tables of its own yet.
    pub(crate) fn is_copy(&self) -> bool {
        self.shared.get() & COPY == COPY
    }

    /// This copy of a cell counts the blocks its source counts, as the source
    /// goes on to. Called before anything changes it.
    pub fn count_as_source(&mut self) {
        self.shared.set(self.shared.get() | AS_SOURCE);
    }

    /// Whether the cell counts the blocks its tables say.
    pub(crate) fn counts(&self) -> bool {
        self.shared.get() & (COPY | AS_SOURCE) != COPY
    }

    /// Lets go of the files; how many of the [`blocks`](Self::blocks) it
    /// counts others still hold. One look for a copy that changed no file, else one
    /// at each block of the files it changed.
    pub fn leave(self) -> u64 {
        let (all, counts, account) = (self.blocks(), self.counts(), self.tables.account);
        match Arc::into_inner(self.tables) {
            Some(t) if counts => (t.inodes.into_iter().flatten())
                .map(|record| leave_record(record, account))
                .sum(),
            _ => all,
        }
    }

    /// [`leave`](Self::leave), but what others share stays, held. Those they
    /// give up at once may be counted.
    pub fn leave_shared(self) -> (HeldFiles, u64) {
        let shared = self.blocks_shared();
        let held = match Arc::try_unwrap(self.tables) {
            Ok(tables) => HeldFiles::of(tables),
            Err(tables) => HeldFiles::whole(tables),
        };
        (held, shared)
    }

    /// The [`blocks`](Self::blocks) that others hold too, for one that
    /// keeps its files: those others give up at once may be among them.
    pub fn blocks_shared(&self) -> u64 {
        match Arc::strong_count(&self.tables) {
            1 if self.counts() => (self.tables.inodes.iter().flatten())
                .map(|record| crate::room::held_by_others(record, self.tables.account))
                .sum(),
            _ => self.blocks(),
        }
    }

    /// What [`own`](Self::own) needs.
    pub fn own_copies(&self) -> Copies {
        let (bytes, names) = self.own_cost();
        let rest = bytes.saturating_sub(names);
        match Arc::strong_count(&self.tables) {
            // What it moves counts for its lender.
            1 => Copies {
                bytes,
                names,
                list: rest,
                lent: 0,
                queue: 0,
            },
            _ => Copies {
                bytes: bytes - rest + Lent::counts(rest),
                names,
                list: 0,
                lent: Lent::counts(rest),
                queue: 0,
            },
        }
    }

    /// [`own`](Self::own), `paid` bytes of the copy counted as
    /// [`lend`](Self::lend) says.
    pub fn own_lent(&mut self, paid: u64) {
        // Without a reason to hold on to the old ones they stay in place.
        let looks = self.shared.get() & INHERITS == 0;
        let old = (paid > 0 && looks).then(|| Arc::downgrade(&self.tables));
        self.own();
        if let Some(old) = old {
            let lent = self.lent.get_or_insert_default();
            lent.push((Held::Tables, old, paid));
            lent.sure = lent.len();
        } else if paid > 0 {
            self.lent.get_or_insert_default().bytes += paid;
        }
    }

    /// The next operation has [room](Tables::grant), and `paid` bytes of
    /// what it copies count against the cell's memory: until nobody else
    /// holds what it copied, which [`lent_back`](Self::lent_back) says.
    pub fn lend(&mut self, paid: u64) {
        if paid > 0 {
            let lent = self.lent.get_or_insert_default();
            self.tables.lends(paid, |old| lent.push(old));
        }
    }

    /// Of `asked`, what process of a crew [lends](Tables::lends) to what an
    /// operation in this hold may copy, takes what is copied by now: by that
    /// operation if it is `done`, to be counted on; else by another process,
    /// which counts it. Returns the bytes that count no more.
    pub(crate) fn lent_in_crew(&mut self, asked: &mut Vec<Old>, done: bool) -> u64 {
        let mut back = 0;
        let mut at = 0;
        while let Some((held, old, _)) = asked.get(at) {
            let now = self.tables.weak(*held);
            if now.is_some_and(|now| now.as_ptr().cast::<()>() == old.as_ptr().cast()) {
                at += 1;
                continue;
            }
            let (held, old, bytes) = asked.swap_remove(at);
            if !done {
                back += bytes;
            } else if self.was_inherited(held) {
                self.lent.get_or_insert_default().bytes += bytes;
            } else if old.strong_count() > 0 {
                let lent = self.lent.get_or_insert_default();
                lent.push((held, old, bytes));
                lent.sure = lent.len();
            } else {
                back += bytes;
            }
        }
        back
    }

    /// The operation is over: the bytes counted for it that no longer do,
    /// of what it did not copy after all, or nobody else holds by now. What it
    /// got from a template counts until it ends.
    #[must_use = "bytes to credit"]
    pub fn end_lend(&mut self) -> u64 {
        let Some(lent) = &mut self.lent else {
            return 0;
        };
        let mut back = 0;
        let mut at = lent.sure;
        while at < lent.len() {
            let (held, old, _) = &lent.part(at / Lent::PART)[at % Lent::PART];
            let now = self.tables.weak(*held);
            let copied = now.is_none_or(|now| now.as_ptr().cast::<()>() != old.as_ptr().cast());
            let still = old.strong_count() > 0;
            if copied
                && self.tables.inherited.is_some()
                && Arc::make_mut(&mut self.tables).was_inherited(*held)
            {
                let counted = lent.remove(at);
                lent.bytes += counted;
            } else if copied && still {
                at += 1;
            } else {
                back += lent.remove(at);
            }
        }
        lent.sure = at;
        back
    }

    /// Looks through [`Lent::LOOK`] of what others held, going on where it
    /// last stopped: the bytes counted for what they no longer do, which
    /// count no more.
    #[must_use = "bytes to credit"]
    pub fn lent_back(&mut self) -> u64 {
        let Some(lent) = &mut self.lent else {
            return 0;
        };
        let back = lent.look();
        let held = lent.len();
        lent.most = held + held.min(Lent::LOOK) / 2;
        lent.sure = held;
        if lent.bytes == 0 && lent.reported.is_empty() {
            self.lent = None;
        }
        back
    }

    /// Whether [`lent_back`](Self::lent_back) is worth a look: always when
    /// the cell is `short`, else once there is half as much again as it left,
    /// or half a look.
    #[inline]
    pub fn may_have_back(&self, short: bool) -> bool {
        let grown = |l: &Lent| short || l.len() > l.most;
        self.lent.as_deref().is_some_and(grown)
    }

    /// What the cell shares now counts until it ends once it copies it, and so
    /// does what it counted for others until now: it is a template, whose
    /// copies are the same, or shares its tables with one and left its domain.
    pub fn inherit(&mut self) {
        self.shared.set(self.shared.get() | INHERITS);
        self.forget_others();
    }

    /// [`inherit`](Self::inherit) for a cell with tables of its own that left
    /// its domain, for what others still hold and `base`, what new cells start
    /// with, has not: none, no bit. The bytes its tables take more,
    /// [`held_cost`](Tables::held_cost) at most.
    #[must_use = "bytes to count"]
    pub fn inherit_held(&mut self, base: &Fs) -> u64 {
        if self.held_cost(base) == 0 {
            self.forget_others();
            return 0;
        }
        let t = Arc::make_mut(&mut self.tables);
        let had = t.inherited_bytes();
        t.inherited = Inherited::held(t, base);
        let more = t.inherited_bytes().saturating_sub(had);
        t.own_bytes += more;
        self.forget_others();
        more
    }

    fn forget_others(&mut self) {
        if let Some(lent) = &mut self.lent {
            (lent.full, lent.last) = (VecDeque::new(), Vec::new());
            (lent.sure, lent.most) = (0, 0);
        }
    }

    /// The bytes counted for what others hold, or did when
    /// [`lent_back`](Self::lent_back) last looked.
    pub fn lent(&self) -> u64 {
        self.lent.as_ref().map_or(0, |l| l.bytes)
    }
}

impl Default for Fs {
    fn default() -> Self {
        Self::new()
    }
}

impl core::ops::Deref for Fs {
    type Target = Tables;
    fn deref(&self) -> &Tables {
        &self.tables
    }
}

impl core::ops::DerefMut for Fs {
    /// Changes go to this cell's own copy of the tables.
    fn deref_mut(&mut self) -> &mut Tables {
        Arc::make_mut(&mut self.tables)
    }
}

/// Bytes the copy of a file's record takes besides its block list, or the
/// old one while the cell that copied it [counts it](Fs::lend). As much as
/// any record or object takes that [moves](Holders::Lender).
pub(crate) const RECORD: u64 = 128;
/// Bytes of the counts of an [`Arc`].
const COUNTS: u64 = 16;
const _: () = assert!(size_of::<Inode>() as u64 + COUNTS <= RECORD);
const _: () = assert!(size_of::<io::Object>() as u64 + COUNTS <= RECORD);

/// Who holds something of a cell's files besides the cell.
#[derive(PartialEq, Eq)]
enum Holders {
    /// Nobody: it changes in place.
    Us,
    /// Only a cell that [counts](Fs::lend) for it, and has not looked since
    /// the others let go: [`Arc::make_mut`] moves it to a new allocation
    /// and leaves the old one to that cell. What it refers to stays.
    Lender,
    /// Others who read it: a change copies it.
    Others,
}

/// Whether others hold `held`, or [count](Fs::lend) for it.
pub(crate) fn is_held<T>(held: &Arc<T>) -> bool {
    holders(held) != Holders::Us
}

#[inline(always)]
fn holders<T>(held: &Arc<T>) -> Holders {
    if Arc::strong_count(held) > 1 {
        return Holders::Others;
    }
    // A lender took its weak reference before it let go of its strong one,
    // which was seen above: with this it is seen too. It may go meanwhile,
    // which asks for a move that is not made.
    fence(Ordering::Acquire);
    match Arc::weak_count(held) {
        0 => Holders::Us,
        _ => Holders::Lender,
    }
}

/// Bytes of a file's block list of `slots` slots.
fn list(slots: usize) -> u64 {
    (slots * size_of::<Option<Shared>>()) as u64
}

impl Tables {
    /// What the last operation asked to copy that others hold, with its part
    /// of `paid`, the bytes counted for all of it ([`Fs::lend`]).
    pub(crate) fn lends(&self, mut paid: u64, mut each: impl FnMut(Old)) {
        for &(at, bytes) in &self.own.sharing {
            let Some(old) = self.weak(at) else {
                continue;
            };
            let mut bytes = bytes.min(paid);
            paid -= bytes;
            if paid < Lent::COST {
                // Too little for a place of its own.
                bytes += core::mem::take(&mut paid);
            }
            each((at, old, bytes));
            if paid == 0 {
                break; // no room was left
            }
        }
    }

    /// The inode or object at `at`, if there is one.
    fn weak(&self, at: Held) -> Option<Weak<dyn Any + Send + Sync>> {
        Some(match at {
            Held::Tables => return None,
            Held::Inode(i) => Arc::<Inode>::downgrade(self.inodes.get(i as usize)?.as_ref()?),
            Held::Object(i) => {
                Arc::<io::Object>::downgrade(self.objects.get(i as usize)?.as_ref()?)
            }
        })
    }

    /// What the operation that just failed with [`Error::NoMemory`] needs.
    pub fn copies(&self) -> Copies {
        self.own.copies
    }

    /// Gives the next operation what [`copies`](Self::copies) said, whose
    /// memory the caller holds and whose names it counted, until
    /// [`end_grant`](Self::end_grant). Returns the bytes of names that
    /// another process of a crew counted since.
    pub fn grant(&mut self) -> u64 {
        self.own.room = self.own.copies.bytes.max(1);
        let names = self.own.copies.names;
        let owed = names.min(self.owed);
        self.owed -= owed;
        names - owed
    }

    /// The operation given room is over.
    pub fn end_grant(&mut self) {
        self.own.room = 0;
    }

    /// Runs `f`, an operation of the host, without asking for what it
    /// copies.
    pub fn unasked<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let room = core::mem::replace(&mut self.own.room, u64::MAX);
        let out = f(self);
        self.own.room = room;
        // It may have removed names not counted yet.
        self.owed = self.owed.min(self.names);
        out
    }

    /// Whether inodes `inos` can be changed: each is the cell's own, with
    /// its names counted, or there is room for the copies.
    #[inline]
    pub(crate) fn may_change(&mut self, inos: &[Ino]) -> Result<()> {
        // Room given is looked at too: others may have let go of a volume's
        // tables since they were asked for, and not of what is in them.
        let own = self.own.room == u64::MAX
            || self.owed == 0 && inos.iter().all(|&i| holders(self.record(i)) == Holders::Us);
        match own {
            true => Ok(()),
            false => self.ask_inodes(inos),
        }
    }

    /// Whether inode `ino` can get a new record: the old one goes, or there
    /// is room for both.
    #[inline]
    pub(crate) fn may_replace(&mut self, ino: Ino) -> Result<()> {
        if self.own.room == u64::MAX || holders(self.record(ino)) == Holders::Us {
            return Ok(());
        }
        let record = Copies {
            bytes: RECORD,
            list: RECORD,
            ..Copies::default()
        };
        self.ask(record, Vec::new())
    }

    /// As [`may_change`](Self::may_change), for file `ino`, about to have
    /// block `b`: its list may have to grow too, both held meanwhile.
    /// Inlined, as [`to_change`](crate::to_change) is, for each block of a write.
    #[inline(always)]
    pub(crate) fn may_grow(&mut self, ino: Ino, b: usize) -> Result<()> {
        /// Slots up to which a list of the cell's own grows without asking
        /// (32 KiB).
        const SMALL: usize = 4096;
        let held = self.record(ino);
        let held_by = holders(held);
        let own = held_by != Holders::Others;
        if held_by == Holders::Us && b < SMALL {
            return Ok(());
        }
        let Node::File(f) = &held.node else {
            return Ok(());
        };
        let copied = if own { 0 } else { f.blocks.len() };
        // A copy has no slots to spare.
        let slots = if own { f.blocks.capacity() } else { copied };
        let grown = if b >= slots { 2 * (b + 1) } else { 0 };
        let moved = if held_by == Holders::Lender {
            RECORD
        } else {
            0
        };
        let lent = match own {
            true => 0,
            false => Lent::counts(RECORD + list(copied)),
        };
        let copies = Copies {
            bytes: lent + moved + list(grown),
            names: 0,
            list: moved + list(grown),
            lent,
            queue: 0,
        };
        let mut sharing = self.no_sharing();
        sharing.push((Held::Inode(ino), lent));
        self.ask(copies, sharing)
    }

    /// Whether descriptor `fd`, of description `d`, can be closed: the pipe
    /// it may be the last of an end of, and the `epoll` lists it is in, are
    /// the cell's own, or there is room for the copies.
    #[inline]
    pub(crate) fn may_close(&mut self, fd: Fd, d: u32) -> Result<()> {
        match self.own.room == u64::MAX || self.objects.is_empty() {
            true => Ok(()),
            false => self.ask_close(fd, d),
        }
    }

    fn ask_close(&mut self, fd: Fd, d: u32) -> Result<()> {
        let pipe = match &self.descs[d as usize] {
            Some(Desc {
                target: Target::Pipe(i, _),
                refs: 1,
                ..
            }) => Some(*i as usize),
            _ => None,
        };
        self.ask_ends(|listed| listed == fd, |i| pipe == Some(i))
    }

    /// As [`may_close`](Self::may_close), for all the descriptors that are
    /// `gone`. A pipe counts whichever of its ends are among them, though
    /// one that stays open elsewhere does not change.
    pub(crate) fn may_close_all(&mut self, gone: impl Fn(Fd) -> bool) -> Result<()> {
        if self.own.room == u64::MAX || self.objects.is_empty() {
            return Ok(());
        }
        let mut pipes = alloc::vec![false; self.objects.len()];
        for (fd, slot) in self.own.fds.iter().enumerate() {
            if let Some((d, _)) = slot
                && gone(fd as Fd)
                && let Some(desc) = &self.descs[*d as usize]
                && let Target::Pipe(i, _) = desc.target
            {
                pipes[i as usize] = true;
            }
        }
        self.ask_ends(gone, |i| pipes[i])
    }

    /// Asks for the copies of the `epoll` lists that hold a descriptor that
    /// is `gone`, and of the pipes `ends` says.
    fn ask_ends(&mut self, gone: impl Fn(Fd) -> bool, ends: impl Fn(usize) -> bool) -> Result<()> {
        let gone = self.interests_gone(gone);
        let copied = |(i, o): (usize, &Option<Arc<io::Object>>)| {
            let o = o.as_ref().filter(|o| holders(o) != Holders::Us)?;
            let changes = match &**o {
                io::Object::Epoll(list) => list.iter().any(&gone),
                _ => ends(i),
            };
            changes.then_some(i as u32)
        };
        let objects: Vec<_> = (self.objects.iter().enumerate())
            .filter_map(copied)
            .collect();
        self.ask_objects(&objects)
    }

    fn ask_objects(&mut self, objects: &[u32]) -> Result<()> {
        let (c, sharing) = self.objects_copied(objects);
        self.ask(c, sharing)
    }

    /// What the cell's own copies of `objects` take, and what they lend.
    fn objects_copied(&mut self, objects: &[u32]) -> (Copies, Vec<(Held, u64)>) {
        let mut c = Copies::default();
        let mut sharing = self.no_sharing();
        for &i in objects {
            let Some(o) = &self.objects[i as usize] else {
                continue;
            };
            match holders(o) {
                Holders::Others => {
                    let lent = Lent::counts(o.size());
                    sharing.push((Held::Object(i), lent));
                    (c.bytes, c.lent) = (c.bytes + lent, c.lent + lent);
                }
                Holders::Lender => (c.bytes, c.list) = (c.bytes + RECORD, c.list + RECORD),
                Holders::Us => {}
            }
        }
        (c, sharing)
    }

    /// As [`may_change`](Self::may_change), for object `i`.
    #[inline]
    pub(crate) fn may_change_object(&mut self, i: u32) -> Result<()> {
        match &self.objects[i as usize] {
            Some(o) if holders(o) != Holders::Us => self.ask_objects(&[i]),
            _ => Ok(()),
        }
    }

    /// Room for `n` more bytes in pipe `i`, which the caller has made sure
    /// [`PIPE_CAP`](io::PIPE_CAP) leaves: its own copy of the pipe, and a
    /// longer buffer, asked for together.
    #[cold]
    #[inline(never)]
    pub(crate) fn grow_pipe(&mut self, i: u32, n: usize) -> Result<()> {
        let io::Object::Pipe { data, .. } = self.object(i) else {
            return Ok(());
        };
        if data.capacity() - data.len() >= n {
            return Ok(());
        }
        let want = io::longer(data, n);
        let (mut c, sharing) = self.objects_copied(&[i]);
        (c.bytes, c.queue) = (c.bytes + want as u64, want as u64);
        self.ask(c, sharing)?;
        if let io::Object::Pipe { data, .. } = self.object_mut(i) {
            data.try_reserve_exact(want - data.len())
                .map_err(|_| Error::NoMemory)?;
        }
        Ok(())
    }

    pub(crate) fn record(&self, ino: Ino) -> &Arc<Inode> {
        self.inodes[ino as usize]
            .as_ref()
            .expect("inode numbers in use are valid")
    }

    #[cold]
    #[inline(never)]
    fn ask_inodes(&mut self, inos: &[Ino]) -> Result<()> {
        if self.own.room > 0 {
            // Asked before, and its names counted: they are not walked again.
            let copied = |(at, &ino): (usize, &Ino)| {
                let held = self.record(ino);
                match (holders(held), &held.node) {
                    (Holders::Us, _) => 0,
                    _ if inos[..at].contains(&ino) => 0,
                    (Holders::Lender, _) => RECORD,
                    (_, Node::Dir { entries, .. }) => view::copy_of(entries),
                    (_, Node::File(f)) => RECORD + list(f.blocks.len()),
                    _ => 0,
                }
            };
            if inos.iter().enumerate().map(copied).sum::<u64>() <= self.own.room {
                return Ok(());
            }
        }
        let mut c = Copies::default();
        let mut sharing = self.no_sharing();
        for (at, &ino) in inos.iter().enumerate() {
            if inos[..at].contains(&ino) {
                continue;
            }
            let held = self.record(ino);
            let (bytes, names) = match &held.node {
                Node::Dir { entries, .. } => (view::copy_of(entries), view::names_of(entries)),
                Node::File(f) => (RECORD + list(f.blocks.len()), 0),
                _ => (0, 0),
            };
            // Names count with the cell's files from now on; the rest of the
            // copy while others hold the old one.
            let names = names.min(self.owed - c.names);
            c.names += names;
            match holders(held) {
                Holders::Us => {}
                Holders::Lender => (c.bytes, c.list) = (c.bytes + RECORD, c.list + RECORD),
                Holders::Others if bytes == 0 => {}
                Holders::Others => {
                    let rest = bytes.saturating_sub(names);
                    let lent = Lent::counts(rest);
                    sharing.push((Held::Inode(ino), lent));
                    (c.bytes, c.lent) = (c.bytes + bytes - rest + lent, c.lent + lent);
                }
            }
        }
        self.ask(c, sharing)
    }

    /// The list of what the last operation asked for, empty, to fill again.
    fn no_sharing(&mut self) -> Vec<(Held, u64)> {
        let mut sharing = core::mem::take(&mut self.own.sharing);
        sharing.clear();
        sharing
    }

    /// Whether the operation may copy `c`; if not, `c` is kept for the
    /// caller to ask for, and what of it is `sharing`.
    fn ask(&mut self, c: Copies, sharing: Vec<(Held, u64)>) -> Result<()> {
        // With room given, its names were counted too.
        if c == Copies::default() || self.own.room > 0 && c.bytes <= self.own.room {
            return Ok(());
        }
        self.own.copies = c;
        self.own.sharing = sharing;
        Err(Error::NoMemory)
    }

    /// The cell has something new in the place of `held`: what was there it did
    /// not get, unless the operation under way copied it and counts it yet.
    pub(crate) fn is_new(&mut self, held: Held) {
        if self.own.sharing.iter().all(|&(at, _)| at != held) {
            self.was_inherited(held);
        }
    }

    /// Whether the cell got `held` from a template; it is its own now.
    fn was_inherited(&mut self, held: Held) -> bool {
        (self.inherited.as_mut()).is_some_and(|inherited| inherited.take(held))
    }

    fn inherited_bytes(&self) -> u64 {
        let bytes = |i: &Inherited| size_of_val(i) + size_of_val(&i.bits[..]);
        self.inherited.as_deref().map_or(0, bytes) as u64
    }

    /// Bytes [`Fs::own`] takes for the bits of a copy of a template.
    pub(crate) fn inherited_cost(&self) -> u64 {
        Inherited::size(self)
    }

    /// Bytes [`Fs::inherit_held`] takes: none if there is nothing to mark and
    /// it has no bits, which one that has them keeps.
    pub fn held_cost(&self, base: &Tables) -> u64 {
        match self.inherited.is_some() || Inherited::shared(self, base).any(|held| held) {
            true => Inherited::size(self),
            false => 0,
        }
    }

    /// Bytes a copy of the tables takes, what they refer to not included.
    pub(crate) fn size(&self) -> u64 {
        (size_of::<Self>()
            + size_of_val(&self.inodes[..])
            + size_of_val(&self.descs[..])
            + size_of_val(&self.own.fds[..])
            + self.opened.as_ref().map_or(0, |o| {
                size_of_val(&o.free_fds[..])
                    + size_of_val(&o.free_descs[..])
                    + size_of_val(&o.on[..])
            })
            + size_of_val(&self.objects[..])) as u64
            + self.place_bytes
            + size_of_val(&self.locks[..]) as u64
            + self.inherited_bytes()
            + self.views().map_or(0, view::Views::size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        /// However things are lent, let go of, looked for and given back by
        /// an operation that did not copy them: what is counted is what the
        /// list says, never less than what is held, and just that after as
        /// many looks as the list has parts of [`Lent::LOOK`].
        #[test]
        fn what_is_lent_is_what_a_full_look_finds(
            ops in prop::collection::vec((0u8..5, 1usize..12_000, any::<usize>()), 1..12),
        ) {
            let mut lent = Lent::default();
            let mut held: Vec<(Arc<u64>, u64)> = Vec::new();
            for (op, n, seed) in ops {
                match op {
                    0..=1 => for i in 0..n {
                        let (thing, bytes) = (Arc::new(0u64), Lent::COST + (i % 7) as u64);
                        let old: Arc<dyn Any + Send + Sync> = thing.clone();
                        lent.push((Held::Tables, Arc::downgrade(&old), bytes));
                        held.push((thing, bytes));
                    },
                    2 => {
                        let mut i = seed;
                        held.retain(|_| { i = i.wrapping_mul(31).wrapping_add(7); i % 5 > n % 5 });
                    }
                    3 => _ = lent.look(),
                    // The last ones, as an operation gives them back.
                    _ => for _ in 0..n.min(lent.len()) {
                        let at = lent.len() - 1 - seed % n.min(lent.len());
                        let gone = lent.part(at / Lent::PART)[at % Lent::PART].1.as_ptr();
                        let bytes = lent.remove(at);
                        if let Some(i) = held.iter().position(|h| Arc::as_ptr(&h.0).cast::<()>() == gone.cast()) {
                            prop_assert_eq!(held.swap_remove(i).1, bytes);
                        }
                    },
                }
                let all = lent.full.iter().flatten().chain(&lent.last).map(|o| o.2).sum::<u64>();
                prop_assert_eq!(lent.bytes, all);
                let full = |p: &Vec<Old>| p.len() == Lent::PART;
                prop_assert!(lent.full.iter().all(full));
                prop_assert!(!lent.last.is_empty() || lent.full.is_empty());
                prop_assert!(lent.bytes >= held.iter().map(|h| h.1).sum());
            }
            for _ in 0..lent.len().div_ceil(Lent::LOOK) {
                lent.look();
            }
            prop_assert_eq!(lent.bytes, held.iter().map(|h| h.1).sum::<u64>());
            prop_assert_eq!(lent.len(), held.len());
        }
    }
}
