//! Copies of what a cell shares with its forks (change
//! `bound-file-copies`). A fork shares its source's tables, directories,
//! files and pipes, and copies one at its first change. A copy is as large
//! as the cell made it, so the kernel is asked for its memory first: an
//! operation says what it would copy before it changes anything.

use super::*;
use core::any::Any;
use core::cell::Cell;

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
    /// ([`lend`](Self::lend)); its forks count their own.
    lent: Option<Box<Lent>>,
}

/// Something of the cell's files that other cells may hold too.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Held {
    Inode(Ino),
    Object(u32),
}

/// What a cell with a memory limit counts because it copied what others
/// still hold: one side holds the old one and the other the copy, and only
/// one of them is counted as part of the cell's files.
#[derive(Debug, Default)]
struct Lent {
    /// Of the operation that has room: what it may copy, and the bytes
    /// counted for it.
    asked: Vec<(Held, Weak<dyn Any + Send + Sync>, u64)>,
    /// The old ones, while others hold them.
    held: Vec<(Weak<dyn Any + Send + Sync>, u64)>,
    /// How many `held` may be before those let go of are looked for.
    most: usize,
}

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
    /// are used, or 1 KB of a directory in another cell's volume.
    pub list: u64,
    /// How many of `bytes` a memory limit counts, as far as it leaves room,
    /// until nobody else holds what is copied ([`Fs::lend`]).
    pub lent: u64,
}

impl Copies {
    /// The bytes a cell pays for whose memory limit leaves `left`: those it
    /// counts, and those of [`list`](Self::list).
    pub fn paid(&self, left: u64) -> (u64, u64) {
        let left = left.saturating_sub(self.names);
        let lent = self.lent.min(left);
        (self.names + lent, self.list.min(left - lent))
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
        Self {
            tables: self.tables.clone(),
            shared: Cell::new(self.shared.get() | COPY),
            lent: None,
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
        }
    }

    pub(crate) fn of(tables: Tables) -> Self {
        Self {
            tables: Arc::new(tables),
            shared: Cell::new(OWN),
            lent: None,
        }
    }

    /// Sets the cell's quotas on descriptors and sockets
    /// ([`Tables::set_limits`]). Copies nothing.
    pub fn set_limits(&mut self, files: usize, sockets: usize) {
        match self.is_shared() {
            true => {
                let sockets = u32::try_from(sockets).unwrap_or(u32::MAX);
                let limits = (files.min(FD_MAX) as u64) << 16 | u64::from(sockets) << 32;
                self.shared.set(self.shared.get() & COPY | LIMITS | limits);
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
        let size = self.tables.size();
        let copied = match Arc::strong_count(&self.tables) {
            1 => 0,
            _ => size + self.tables.volumes_cost(),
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
        }
        t.own_bytes = t.own_bytes.max(t.size());
        t.room = 0;
        if let Some((files, sockets)) = waiting(was) {
            t.set_limits(files, sockets);
        }
    }

    /// What [`own`](Self::own) needs.
    pub fn own_copies(&self) -> Copies {
        let (bytes, names) = self.own_cost();
        Copies {
            bytes,
            names,
            list: 0,
            lent: bytes.saturating_sub(names),
        }
    }

    /// [`own`](Self::own), `paid` bytes of the copy counted as
    /// [`lend`](Self::lend) says.
    pub fn own_lent(&mut self, paid: u64) {
        let old = Arc::downgrade(&self.tables);
        self.own();
        if paid > 0 {
            self.lent.get_or_insert_default().held.push((old, paid));
        }
    }

    /// The next operation has [room](Tables::grant), and `paid` bytes of
    /// what it copies count against the cell's memory: until nobody else
    /// holds what it copied, which [`lent_back`](Self::lent_back) says.
    pub fn lend(&mut self, mut paid: u64) {
        if paid == 0 {
            return;
        }
        let lent = self.lent.get_or_insert_default();
        for &(at, bytes) in &self.tables.sharing {
            let Some(old) = self.tables.weak(at) else {
                continue;
            };
            let bytes = bytes.min(paid);
            paid -= bytes;
            lent.asked.push((at, old, bytes));
        }
    }

    /// The operation is over: the bytes counted for it that no longer do,
    /// of what it did not copy after all, or nobody else holds by now.
    #[must_use = "bytes to credit"]
    pub fn end_lend(&mut self) -> u64 {
        let Some(lent) = &mut self.lent else {
            return 0;
        };
        let mut back = 0;
        for (at, old, bytes) in lent.asked.drain(..) {
            let now = self.tables.weak(at);
            let copied = now.is_none_or(|now| now.as_ptr().cast::<()>() != old.as_ptr().cast());
            match copied && old.strong_count() > 0 {
                true => lent.held.push((old, bytes)),
                false => back += bytes,
            }
        }
        back
    }

    /// The bytes counted for what others held and no longer do, which count
    /// no more.
    #[must_use = "bytes to credit"]
    pub fn lent_back(&mut self) -> u64 {
        let Some(lent) = &mut self.lent else {
            return 0;
        };
        let mut back = 0;
        lent.held.retain(|(old, bytes)| {
            let held = old.strong_count() > 0;
            back += if held { 0 } else { *bytes };
            held
        });
        lent.most = 2 * lent.held.len();
        if lent.held.is_empty() && lent.asked.is_empty() {
            self.lent = None;
        }
        back
    }

    /// Whether [`lent_back`](Self::lent_back) is worth a look: always when
    /// the cell is `short`, else once twice as much is held as it left.
    #[inline]
    pub fn may_have_back(&self, short: bool) -> bool {
        self.lent
            .as_ref()
            .is_some_and(|l| short || l.held.len() > l.most)
    }

    /// The bytes counted for what others hold, or did when
    /// [`lent_back`](Self::lent_back) last looked.
    pub fn lent(&self) -> u64 {
        let held = self.lent.iter().flat_map(|l| &l.held);
        held.map(|(_, bytes)| bytes).sum()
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
/// old one while the cell that copied it [counts it](Fs::lend).
const RECORD: u64 = 128;

/// Bytes of a file's block list of `slots` slots.
fn list(slots: usize) -> u64 {
    (slots * size_of::<Option<Shared>>()) as u64
}

impl Tables {
    /// The inode or object at `at`, if there is one.
    fn weak(&self, at: Held) -> Option<Weak<dyn Any + Send + Sync>> {
        Some(match at {
            Held::Inode(i) => Arc::<Inode>::downgrade(self.inodes.get(i as usize)?.as_ref()?),
            Held::Object(i) => {
                Arc::<io::Object>::downgrade(self.objects.get(i as usize)?.as_ref()?)
            }
        })
    }

    /// What the operation that just failed with [`Error::NoMemory`] needs.
    pub fn copies(&self) -> Copies {
        self.copies
    }

    /// Gives the next operation what [`copies`](Self::copies) said, whose
    /// memory the caller holds and whose names it counted, until
    /// [`end_grant`](Self::end_grant).
    pub fn grant(&mut self) {
        self.room = self.copies.bytes.max(1);
        self.owed -= self.copies.names;
    }

    /// The operation given room is over.
    pub fn end_grant(&mut self) {
        self.room = 0;
    }

    /// Runs `f`, an operation of the host, without asking for what it
    /// copies.
    pub fn unasked<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let room = core::mem::replace(&mut self.room, u64::MAX);
        let out = f(self);
        self.room = room;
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
        let own = self.room == u64::MAX
            || self.owed == 0 && inos.iter().all(|&i| Arc::strong_count(self.record(i)) == 1);
        match own {
            true => Ok(()),
            false => self.ask_inodes(inos),
        }
    }

    /// As [`may_change`](Self::may_change), for file `ino`, about to have
    /// block `b`: its list may have to grow too, both held meanwhile.
    #[inline]
    pub(crate) fn may_grow(&mut self, ino: Ino, b: usize) -> Result<()> {
        /// Slots up to which a list of the cell's own grows without asking
        /// (32 KiB).
        const SMALL: usize = 4096;
        let held = self.record(ino);
        let own = Arc::strong_count(held) == 1;
        if own && b < SMALL {
            return Ok(());
        }
        let Node::File(f) = &held.node else {
            return Ok(());
        };
        let copied = if own { 0 } else { f.blocks.len() };
        // A copy has no slots to spare.
        let slots = if own { f.blocks.capacity() } else { copied };
        let grown = if b >= slots { 2 * (b + 1) } else { 0 };
        let lent = if own { 0 } else { RECORD + list(copied) };
        let sharing = [(Held::Inode(ino), lent)];
        self.ask(
            Copies {
                bytes: lent + list(grown),
                names: 0,
                list: list(grown),
                lent,
            },
            &sharing,
        )
    }

    /// Whether descriptor `fd`, of description `d`, can be closed: the pipe
    /// it may be the last of an end of, and the `epoll` lists it is in, are
    /// the cell's own, or there is room for the copies.
    #[inline]
    pub(crate) fn may_close(&mut self, fd: Fd, d: u32) -> Result<()> {
        match self.room == u64::MAX || self.objects.is_empty() {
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
        if self.room == u64::MAX || self.objects.is_empty() {
            return Ok(());
        }
        let mut pipes = alloc::vec![false; self.objects.len()];
        for (fd, slot) in self.fds.iter().enumerate() {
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
        let copied = |(i, o): (usize, &Option<Arc<io::Object>>)| {
            let o = o.as_ref().filter(|o| Arc::strong_count(o) > 1)?;
            let changes = match &**o {
                io::Object::Epoll(list) => list.iter().any(|e| gone(e.fd)),
                _ => ends(i),
            };
            changes.then(|| (Held::Object(i as u32), o.size()))
        };
        let sharing: Vec<_> = (self.objects.iter().enumerate())
            .filter_map(copied)
            .collect();
        self.ask_objects(&sharing)
    }

    fn ask_objects(&mut self, sharing: &[(Held, u64)]) -> Result<()> {
        let bytes = sharing.iter().map(|(_, bytes)| bytes).sum();
        let copies = Copies {
            bytes,
            lent: bytes,
            ..Copies::default()
        };
        self.ask(copies, sharing)
    }

    /// As [`may_change`](Self::may_change), for object `i`.
    #[inline]
    pub(crate) fn may_change_object(&mut self, i: u32) -> Result<()> {
        match &self.objects[i as usize] {
            Some(o) if Arc::strong_count(o) > 1 => {
                let sharing = [(Held::Object(i), o.size())];
                self.ask_objects(&sharing)
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn record(&self, ino: Ino) -> &Arc<Inode> {
        self.inodes[ino as usize]
            .as_ref()
            .expect("inode numbers in use are valid")
    }

    #[cold]
    #[inline(never)]
    fn ask_inodes(&mut self, inos: &[Ino]) -> Result<()> {
        let mut c = Copies::default();
        let mut sharing = Vec::new();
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
            if Arc::strong_count(held) > 1 && bytes > 0 {
                let lent = bytes.saturating_sub(names);
                sharing.push((Held::Inode(ino), lent));
                (c.bytes, c.lent) = (c.bytes + bytes, c.lent + lent);
            }
        }
        self.ask(c, &sharing)
    }

    /// Whether the operation may copy `c`; if not, `c` is kept for the
    /// caller to ask for, and what of it is `sharing`.
    fn ask(&mut self, c: Copies, sharing: &[(Held, u64)]) -> Result<()> {
        // With room given, its names were counted too.
        if c == Copies::default() || self.room > 0 && c.bytes <= self.room {
            return Ok(());
        }
        self.copies = c;
        self.sharing = sharing.to_vec();
        Err(Error::NoMemory)
    }

    /// Bytes a copy of the tables takes, what they refer to not included.
    pub(crate) fn size(&self) -> u64 {
        (size_of::<Self>()
            + size_of_val(&self.inodes[..])
            + size_of_val(&self.descs[..])
            + size_of_val(&self.fds[..])
            + self.opened.as_ref().map_or(0, |o| {
                size_of_val(&o.free_fds[..])
                    + size_of_val(&o.free_descs[..])
                    + size_of_val(&o.on[..])
            })
            + size_of_val(&self.objects[..])) as u64
            + self.place_bytes
            + self.views().map_or(0, view::Views::size)
    }
}
