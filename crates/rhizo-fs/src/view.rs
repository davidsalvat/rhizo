//! Shared file views (design D11 of `add-cell-hierarchy`): a directory
//! subtree of one cell mounted in another's tree.
//!
//! A **snapshot view** is a copy-on-write copy of a subtree taken at the
//! grant ([`Tables::snapshot`]) and mounted read-only in the receiver's own
//! tree ([`Tables::mount_snapshot`]): its directory records are copied, its
//! file records and blocks shared until one side changes them. Nothing
//! flows after the grant.
//!
//! A **live view** shares one [`Volume`] between its owner and its
//! receivers. The owner's first live grant moves the subtree out of its
//! tree into the volume, a tree of its own behind its own lock, mounted
//! back at the same path ([`Tables::share`]); receivers mount the same
//! volume, read-only or read-write ([`Tables::mount_live`]). A path that
//! reaches a live mount goes on in the volume from the volume's root, and
//! a relative path from a directory in a volume stays in it: a volume
//! holds only its subtree, so no path inside it names anything else. A
//! description opened through a live view holds one of the volume's own
//! descriptors ([`ViewFd`]) while it is open, so a file removed from the
//! volume stays readable through it, as on Linux; the offset stays the
//! cell's, so no two cells share one.
//!
//! Both kinds keep to their subtree: `..` at a view's root stays there, and
//! `rename` across a view's boundary fails with `EXDEV`. Revocation
//! ([`Tables::unmount`]) leaves the mount point an empty directory, and
//! descriptors opened through the view fail with `EIO`. A volume's data and
//! names are charged to its owner ([`Tables::charged`]), within what the
//! kernel lets it hold from the owner's budget ([`Volume::set_limit`]);
//! writes and new names past it fail with `ENOSPC`, whoever makes them.
//!
//! Encoded (snapshot format version 13, `codec`), a snapshot view is its
//! files marked read-only, and a live mount its mount point marked as one,
//! holding the volume's files if the cell owns it; descriptions opened
//! through a live view read as revoked. Decoded, such a mount point is
//! detached ([`Tables::detached`]) until the kernel attaches the volume
//! again ([`Tables::attach`]) or forgets it ([`Tables::forget_detached`]).
//! What is open on a volume on disk is recorded (version 20) by node and
//! the commit that made it, and opened again as its volume is attached, if
//! the node is still that one ([`Reopen`]); a kernel that means to attach it
//! keeps the nodes meanwhile, removed ones too ([`Tables::park`]).
//! Files of a live view cannot be mapped or started (`ENODEV`), and Unix
//! socket names cannot be made in one (`EPERM`).

use super::locks::Locks;
use super::*;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The lock a [`Volume`]'s tree is behind, given by the kernel (a spinlock
/// across CPUs) or by host tests: `with` runs `f` once on the tree, alone.
/// It is taken while a cell's own tables are held, never the other way
/// round, and never twice: a volume holds no view.
pub trait Lock: Send + Sync {
    fn with(&self, f: &mut dyn FnMut(&mut Tables));

    /// Runs `f` once on the tree of a view in memory, alone, copying
    /// nothing. `false`, and `f` not run, for a volume on disk, which shares
    /// its tables with nobody.
    fn tree(&self, _f: &mut dyn FnMut(&mut Tree)) -> bool {
        false
    }

    /// A lock of its own on a copy of the tree ([`Tree::copy`]), for
    /// [`Fs::keep_own`]. `None` for a volume on disk, which nobody copies.
    fn copy(&self) -> Option<Box<dyn Lock>> {
        None
    }

    /// Cell `cell` waits for a file lock on this tree that may be free now:
    /// its threads that wait are to make their calls again, those not filed
    /// as waiting yet too. Called with a cell's files held, not the tree.
    fn freed(&self, _cell: u32) {}
}

/// The tree of a view in memory, for its [`Lock`] to hold: tables in place,
/// so using them costs no reference count, but for those a copy left shared
/// until each is used next.
#[derive(Debug)]
pub struct Tree {
    own: Option<Tables>,
    pub(crate) shared: Option<Arc<Tables>>,
    /// Descriptors closed while others share the tables, closed there once
    /// they are copied: a close, and so the end of a cell, needs no memory.
    closed: Vec<Fd>,
    /// The file locks on it, which no copy has.
    locks: Locks,
    /// Whether the cell that has it counts none of the blocks the tables
    /// others share have: those it writes, once the tables are its own.
    apart: bool,
}

impl Tree {
    pub fn new(tables: Tables) -> Self {
        Self {
            own: Some(tables),
            shared: None,
            closed: Vec::new(),
            locks: Locks::default(),
            apart: false,
        }
    }

    /// The tables, copied first if a copy still shares them ([`cost`] bytes,
    /// under the volume's lock, with allocations that may not fail).
    ///
    /// [`cost`]: Self::cost
    pub fn tables(&mut self) -> &mut Tables {
        let Self {
            own,
            shared,
            closed,
            apart,
            ..
        } = self;
        own.get_or_insert_with(|| {
            let shared = shared.take().expect("tables, its own or shared");
            let mut tables = Arc::unwrap_or_clone(shared);
            for fd in core::mem::take(closed) {
                let _ = tables.close(fd);
            }
            if core::mem::take(apart) {
                tables.count_none();
            }
            tables
        })
    }

    /// The tables, to read them.
    pub(crate) fn look(&self) -> &Tables {
        let shared = || self.shared.as_deref().expect("tables, its own or shared");
        self.own.as_ref().unwrap_or_else(shared)
    }

    /// Bytes [`tables`](Self::tables) copies now.
    fn cost(&self) -> u64 {
        let shared = self.shared.as_ref().filter(|t| Arc::strong_count(t) > 1);
        shared.map_or(0, |t| t.size())
    }

    fn close(&mut self, fd: Fd, close: impl FnOnce(&mut Tables)) {
        match self.cost() {
            0 => close(self.tables()),
            _ => self.closed.push(fd),
        }
    }

    /// Another tree with the same tables, shared until either is used.
    pub fn copy(&mut self) -> Self {
        if let Some(tables) = self.own.take() {
            self.shared = Some(Arc::new(tables));
        }
        Self {
            own: None,
            shared: self.shared.clone(),
            closed: self.closed.clone(),
            locks: Locks::default(),
            apart: self.apart,
        }
    }
}

/// The tree of a live view, shared by its owner and its receivers: only
/// the subtree that was shared, behind its own lock.
#[derive(Clone)]
pub struct Volume(pub(crate) Arc<Shared>);

pub(crate) struct Shared {
    tree: Box<dyn Lock>,
    /// Bytes the volume may hold (data blocks and names).
    limit: AtomicU64,
    /// Whether it is on disk.
    stored: bool,
    /// Whether a link was ever in it.
    linked: AtomicBool,
    /// Whether another cell ever could write there.
    written: AtomicBool,
}

impl core::fmt::Debug for Volume {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Volume({:p})", Arc::as_ptr(&self.0))
    }
}

/// Runs `f` on a volume's tables with what is `aside` for a crew's change.
/// `owner`: whether the cell owns the volume.
fn with_aside<R>(
    t: &mut Tables,
    aside: &mut Option<Box<Aside>>,
    owner: bool,
    f: impl FnOnce(&mut Tables) -> R,
) -> R {
    let Some(it) = aside else {
        return f(t);
    };
    it.volume = Some(owner);
    core::mem::swap(&mut t.own.aside, aside);
    let done = f(t);
    core::mem::swap(&mut t.own.aside, aside);
    aside.iter_mut().for_each(|a| a.volume = None);
    done
}

impl Volume {
    /// [`Lock::tree`] of its tree.
    pub(crate) fn tree(&self, f: &mut dyn FnMut(&mut Tree)) -> bool {
        self.0.tree.tree(f)
    }

    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut Tables) -> R) -> R {
        let mut f = Some(f);
        let mut out = None;
        self.0.tree.with(&mut |t| out = f.take().map(|f| f(t)));
        out.expect("a volume's lock runs the closure")
    }

    /// Runs `f` on the volume's file locks, alone, and on its tables, to read
    /// them: copies nothing. Then wakes the cells that waited for what it
    /// freed.
    pub(crate) fn locks<R>(&self, f: impl FnOnce(&Tables, &mut Locks) -> R) -> R {
        let (out, mut woken) = self.on_locks(|t, l| (f(t, l), l.take_woken()));
        // A few at a time: nobody needs memory to free a lock.
        while woken[0] != 0 {
            for cell in woken.into_iter().take_while(|&c| c != 0) {
                self.0.tree.freed(cell);
            }
            woken = self.on_locks(|_, l| l.take_woken());
        }
        out
    }

    fn on_locks<R>(&self, f: impl FnOnce(&Tables, &mut Locks) -> R) -> R {
        let mut f = Some(f);
        let mut out = None;
        let mut run = |t: &Tables, l: &mut Locks| out = f.take().map(|f| f(t, l));
        let tree = self.tree(&mut |t| {
            let mut locks = core::mem::take(&mut t.locks);
            run(t.look(), &mut locks);
            t.locks = locks;
        });
        if !tree {
            self.0.tree.with(&mut |t| {
                let opened =
                    |t: &mut Tables| t.opened.as_mut().map(|o| core::mem::take(&mut o.locks));
                let mut locks = opened(t).unwrap_or_default();
                run(t, &mut locks);
                if let Some(o) = &mut t.opened {
                    o.locks = locks;
                }
            });
        }
        out.expect("a volume's lock runs the closure")
    }

    /// As [`with`](Self::with), to read it: copies nothing.
    pub(crate) fn read<R>(&self, f: impl FnOnce(&Tables) -> R) -> R {
        let mut f = Some(f);
        let mut out = None;
        let mut run = |t: &Tables| out = f.take().map(|f| f(t));
        if !self.tree(&mut |t| run(t.look())) {
            self.0.tree.with(&mut |t| run(t));
        }
        out.expect("a volume's lock runs the closure")
    }

    /// Runs `f`, a change of it by the cell or process that `own` is of, with
    /// its room for what it copies of what other volumes share (module
    /// `copies`), less what the tables take of it from then on; without
    /// enough, what it needs, and nothing changed. `owner`: whether the cell
    /// owns it.
    fn change<R>(
        &self,
        own: &mut Own,
        owner: bool,
        f: impl FnOnce(&mut Tables) -> Result<R>,
    ) -> core::result::Result<Result<R>, Copies> {
        let mut f = Some(f);
        let mut out = None;
        let mut run = |t: &mut Tables, own: &mut Own, room| {
            let was = core::mem::replace(&mut t.own.room, room);
            let done = with_aside(t, &mut own.aside, owner, |t| f.take().map(|f| f(t)));
            t.own.room = was;
            out = done.map(|done| match done {
                Err(Error::NoMemory) => Err(t.copies()),
                done => Ok(done),
            });
        };
        let mut needs = None;
        let tree = self.tree(&mut |t| match t.cost() {
            bytes if bytes > own.room => {
                needs = Some(Copies {
                    bytes,
                    ..Copies::default()
                })
            }
            bytes => {
                let room = match own.room {
                    u64::MAX => u64::MAX,
                    room => room - bytes,
                };
                own.room = room;
                run(t.tables(), own, room)
            }
        });
        if !tree {
            self.0.tree.with(&mut |t| run(t, own, u64::MAX));
        }
        match needs {
            Some(needs) => Err(needs),
            None => out.expect("a volume's lock runs the closure"),
        }
    }

    /// Bytes its next change copies whole.
    pub(crate) fn cost(&self) -> u64 {
        let mut cost = 0;
        self.tree(&mut |t| cost = t.cost());
        cost
    }

    /// Closes its descriptor `fd` by `close`. Needs no memory.
    fn close(&self, fd: Fd, mut close: impl FnMut(&mut Tables)) {
        if !self.tree(&mut |t| t.close(fd, &mut close)) {
            self.with(close);
        }
    }

    /// A volume of its own with what this one holds ([`Lock::copy`]), its
    /// descriptors under the same numbers; what it may grow by is for the
    /// memory of the cell that holds it to say.
    fn copy(&self) -> Option<Self> {
        Some(Volume(Arc::new(Shared {
            tree: self.0.tree.copy()?,
            limit: AtomicU64::new(u64::MAX),
            stored: false,
            linked: AtomicBool::new(self.linked()),
            written: AtomicBool::new(self.written()),
        })))
    }

    /// Whether it may hold links: one was in it once.
    pub(crate) fn linked(&self) -> bool {
        self.0.linked.load(Ordering::Relaxed)
    }

    pub(crate) fn set_linked(&self) {
        self.0.linked.store(true, Ordering::Relaxed);
    }

    /// Whether another cell can write there or once could: any link in it
    /// may be that cell's.
    pub(crate) fn written(&self) -> bool {
        self.0.written.load(Ordering::Relaxed)
    }

    fn set_written(&self) {
        self.0.written.store(true, Ordering::Relaxed);
    }

    /// Sets the bytes the volume may hold, data blocks and names (what the
    /// owner's budget leaves it, which the kernel follows): past it, writes
    /// and new names fail with `ENOSPC`. What it holds already stays.
    pub fn set_limit(&self, bytes: u64) {
        self.0.limit.store(bytes, Ordering::Relaxed);
    }

    /// Kernel memory the volume holds, charged to its owner: the file
    /// blocks it counts and the names.
    pub fn charged(&self) -> u64 {
        self.blocks_charged() + self.read(|t| t.charged() - t.blocks_charged())
    }

    /// The part of [`charged`](Self::charged) that is blocks.
    pub(crate) fn blocks_charged(&self) -> u64 {
        match self.counts() {
            true => self.read(Tables::blocks_charged),
            false => 0,
        }
    }

    /// Kernel memory the volume holds, whoever counts it.
    pub fn holds(&self) -> u64 {
        self.read(|t| t.holds())
    }

    /// Whether the cell that has it counts the blocks its tables say.
    pub(crate) fn counts(&self) -> bool {
        let mut apart = false;
        self.0.tree.tree(&mut |t| apart = t.apart);
        !apart
    }

    /// The cell that has it, a copy of the one that had it, counts none of
    /// its blocks until it writes to them.
    pub(crate) fn count_none(&self) {
        self.0.tree.tree(&mut |t| match &mut t.own {
            Some(tables) => tables.count_none(),
            None => t.apart = true,
        });
    }

    /// Bytes of its memory ([`Shape::memory`](store::format::Shape::memory))
    /// this volume on disk holds now, at least: its cached blocks, its
    /// block maps and its nodes, without their names.
    pub fn held(&self) -> u64 {
        self.read(|t| t.held())
    }

    /// Whether `self` and `other` are the same volume.
    pub fn same(&self, other: &Volume) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Its whole tree for a snapshot view, as [`Tables::snapshot`] takes a
    /// directory: what a receiver exported with its views holds of it.
    pub fn snapshot(&self) -> Result<Subtree> {
        self.read(|t| t.snapshot_in(None, b"/"))
    }

    /// Volume `t` on disk, as [`store::attach`] read it, behind `lock`.
    pub(crate) fn on_disk(t: Tables, lock: impl FnOnce(Tables) -> Box<dyn Lock>) -> Self {
        Volume(Arc::new(Shared {
            tree: lock(t),
            limit: AtomicU64::new(u64::MAX),
            stored: true,
            linked: AtomicBool::new(false),
            written: AtomicBool::new(false),
        }))
    }

    /// For a volume on disk, its identity and the commit that holds every
    /// change made so far, durable or not.
    pub fn stored(&self) -> Option<(store::format::Id, u64)> {
        self.0.stored.then_some(())?;
        self.with(|t| Some((t.disk()?.id(), t.sync_disk(false))))
    }

    /// The next request for the disk of this volume, at `now` milliseconds
    /// of any clock; `None` if there is nothing to ask for now. To be asked
    /// again after each call on the volume and each result, once more
    /// [`COMMIT_MS`](store::commit::COMMIT_MS) after a change, and soon
    /// while the volume [is committing](Self::is_committing): a call does a
    /// bounded part of the work, with or without a request to show.
    pub fn next(&self, now: u64) -> Option<store::Request> {
        self.with(|t| t.next_request(now))
    }

    /// The result of request `tag`: whether the disk did it, and `read`,
    /// which copies block `i` of what a read read. A request that failed,
    /// or that the disk never answered, fails the volume for good; so does
    /// a last commit that no longer reads as it was attached, and then this
    /// says so.
    pub fn done(
        &self,
        tag: u32,
        ok: bool,
        read: impl FnMut(usize, &mut [u8; BLOCK]),
    ) -> core::result::Result<(), &'static str> {
        self.with(|t| t.request_done(tag, ok, read))
    }

    /// A flush of the disk failed, whoever asked for it: a host may tell one
    /// flush only that blocks were lost, whichever they were. So the volume
    /// fails, as after a request of its own that did, if it wrote blocks
    /// that no commit made durable yet; whether it did.
    pub fn flush_failed(&self) -> bool {
        self.with(|t| t.disk_mut().is_some_and(|d| d.flush_failed()))
    }

    /// Whether a commit is under way.
    pub fn is_committing(&self) -> bool {
        self.with(|t| t.is_committing())
    }

    /// Asks for a commit of every change made so far: they are durable once
    /// [`durable`](Self::durable) reaches the number returned.
    pub fn sync(&self) -> Result<u64> {
        self.with(|t| {
            t.disk_works()?;
            Ok(t.sync_disk(true))
        })
    }

    /// In how many milliseconds from `now` [`next`](Self::next) is to be
    /// asked again though no call on the volume or result came: 0 for soon,
    /// `None` for never.
    pub fn due(&self, now: u64) -> Option<u64> {
        self.with(|t| t.due(now))
    }

    /// As [`sync`](Self::sync) before the volume is detached: a volume with
    /// no change since its last commit is not written.
    pub fn finish(&self) -> Result<u64> {
        self.with(|t| {
            t.disk_works()?;
            Ok(t.finish())
        })
    }

    /// Lets this attached volume hold what `more` says, once the table that
    /// says so is durable and not before: what it acknowledges from then on
    /// may be past its old limits. The commit under way goes on. `false`,
    /// having changed nothing, if `more` is another volume's or smaller.
    pub fn grow(&self, mut more: store::Growth) -> bool {
        // What it had for the old limits is freed without the lock.
        self.with(|t| t.grow_disk(&mut more))
    }

    /// The blocks this volume's files span and how many files and
    /// directories it has, if it is on disk.
    pub fn used(&self) -> Option<(u32, u32)> {
        self.with(|t| t.used())
    }

    /// The last commit a power loss leaves whole.
    pub fn durable(&self) -> Result<u64> {
        self.with(|t| {
            t.disk_works()?;
            Ok(t.durable())
        })
    }

    /// What [`Attach`](store::attach::Attach) needs to attach this volume
    /// again if it failed, or if it was attached with such a `Last` and
    /// wrote nothing since; else `None`. Nothing of it may be in flight
    /// then.
    pub fn last(&self) -> Option<store::attach::Last> {
        self.with(|t| t.last())
    }

    /// `NoSpace` unless tree `t` has room for `more` bytes under `limit`.
    fn room(t: &Tables, limit: &AtomicU64, more: u64) -> Result<()> {
        match t.charged().checked_add(more) {
            Some(n) if n <= limit.load(Ordering::Relaxed) => Ok(()),
            _ => Err(Error::NoSpace),
        }
    }
}

/// A directory subtree taken from a cell's files for a snapshot view:
/// record 0 is its root; file records are shared with the source until one
/// side changes them.
#[derive(Debug, Clone)]
pub struct Subtree(Vec<Arc<Inode>>);

impl Subtree {
    /// What a mount of it adds to the [`names`](Tables::names) of the files
    /// it is mounted in, but its mount point's.
    pub fn names(&self) -> u64 {
        let names = |i: &Arc<Inode>| match &i.node {
            Node::Dir { entries, .. } => names_of(entries),
            node => links::target_of(node),
        };
        self.0.iter().map(names).sum()
    }
}

/// Where a view is mounted, and what it is.
#[derive(Debug, Clone)]
pub(crate) struct Mount {
    /// The mount point: a snapshot view's root directory, or the
    /// directory a live view is mounted on (empty in this tree).
    pub(crate) at: Ino,
    /// `None` for a snapshot view.
    pub(crate) live: Option<Live>,
}

#[derive(Debug)]
pub(crate) struct Live {
    pub(crate) volume: Volume,
    pub(crate) write: bool,
    /// Whether this cell's subtree is the volume: it is charged for it.
    pub(crate) owner: bool,
    /// Whether the volume is this cell's alone, no view any more
    /// ([`Fs::keep_own`]): a copy of the cell's files gets its own.
    pub(crate) alone: bool,
    /// Once the cell asked for a file lock there. A copy has none: the
    /// locks are not its own.
    pub(crate) locker: Option<locks::Locker>,
}

impl Clone for Live {
    fn clone(&self) -> Self {
        Self {
            volume: self.volume.clone(),
            locker: None,
            ..*self
        }
    }
}

/// One of a volume's descriptors, held by a description opened through a
/// live view. A copy (a fork) holds one of its own; dropping it closes it.
#[derive(Debug)]
pub(crate) struct ViewFd {
    mount: u32,
    volume: Volume,
    fd: Fd,
    /// Whether its description may hold file locks.
    pub(crate) locked: bool,
    /// Closed already ([`close_aside`](Self::close_aside)).
    closed: bool,
}

impl ViewFd {
    /// Closes it, for a crew, whose `aside` takes what is let go of. `owner`:
    /// whether the cell owns the volume.
    fn close_aside(&mut self, aside: &mut Option<Box<Aside>>, owner: bool) {
        let fd = self.fd;
        self.close(|t| _ = with_aside(t, aside, owner, |t| t.close(fd)));
        self.closed = true;
    }

    #[inline]
    fn close(&self, close: impl FnMut(&mut Tables)) {
        if self.locked {
            let _ = self.locks(|t, l, fd| t.description(fd).map(|d| l.close(d)));
        }
        self.volume.close(self.fd, close);
    }

    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut Tables, Fd) -> R) -> R {
        self.volume.with(|t| f(t, self.fd))
    }

    /// Whether its volume is on disk.
    pub(crate) fn stored(&self) -> bool {
        self.volume.0.stored
    }

    /// As [`with`](Self::with), to read it: copies nothing.
    pub(crate) fn read<R>(&self, f: impl FnOnce(&Tables, Fd) -> R) -> R {
        self.volume.read(|t| f(t, self.fd))
    }

    /// [`Volume::change`] through this descriptor, which leaves the room.
    pub(crate) fn change<R>(
        &self,
        own: &mut Own,
        owner: bool,
        f: impl FnOnce(&mut Tables, Fd) -> Result<R>,
    ) -> core::result::Result<Result<R>, Copies> {
        let room = own.room;
        let done = self.volume.change(own, owner, |t| f(t, self.fd));
        own.room = room;
        done
    }
}

impl ViewFd {
    /// [`Volume::locks`] for this descriptor.
    pub(crate) fn locks<R>(&self, f: impl FnOnce(&Tables, &mut Locks, Fd) -> R) -> R {
        self.volume.locks(|t, l| f(t, l, self.fd))
    }

    /// The mount it is open through.
    pub(crate) fn mount(&self) -> u32 {
        self.mount
    }

    /// The node it is open on and the commit that made it, on a volume on
    /// disk.
    pub(crate) fn node(&self) -> Option<(Ino, u64)> {
        self.read(|t, fd| match t.desc(fd).ok()?.target {
            Target::Inode(ino) => Some((ino, t.disk()?.made(ino)?)),
            _ => None,
        })
    }
}

/// A description, or the working directory, that was open on a volume on
/// disk when a snapshot was taken (format version 20), until the volume is
/// attached again.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Reopen {
    /// `None` for the working directory.
    pub(crate) desc: Option<u32>,
    /// The mount point of its volume.
    pub(crate) at: Ino,
    /// The node, and the commit that made it: a number used again is
    /// another node.
    pub(crate) ino: Ino,
    pub(crate) made: u64,
}

/// What a cell has open on volumes on disk, held for it while it is
/// suspended: no node of it goes, removed or not. Or what it had open on a
/// view that is its own now ([`Fs::keep_own`]).
#[derive(Debug)]
pub struct Parked(Vec<Option<ViewFd>>);

/// Kernel memory a file held open on a volume for a suspended cell takes,
/// counted against the cell's memory: its entry here, and its descriptor and
/// description in the volume's tables, with room for both among the free
/// ones, twice, as lists that grew may have room for as many again.
const OPEN_COST: u64 = 2
    * (size_of::<Option<ViewFd>>()
        + size_of::<Option<(u32, bool)>>()
        + size_of::<Option<Desc>>()
        + size_of::<Fd>()
        + size_of::<u32>()) as u64;

impl Parked {
    /// Closes what is open on `volume`.
    pub fn close(&mut self, volume: &Volume) {
        self.0
            .retain(|f| f.as_ref().is_some_and(|f| !f.volume.same(volume)));
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Clone for ViewFd {
    /// Of a description of its own: a file lock of one is not the other's.
    /// The offset is in the cell's own tables.
    fn clone(&self) -> Self {
        let fd = self.with(|t, fd| {
            let &Desc { target, flags, .. } = t.desc(fd)?;
            let desc = t.new_desc(target, flags);
            t.new_fd(desc, 0, false)
        });
        Self {
            mount: self.mount,
            volume: self.volume.clone(),
            fd: fd.expect("a volume's descriptors are not limited"),
            locked: false,
            closed: false,
        }
    }
}

impl Drop for ViewFd {
    fn drop(&mut self) {
        if !self.closed {
            self.close(|t| _ = t.close(self.fd));
        }
    }
}

/// A live mount point of decoded files that no volume is attached to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Detached {
    pub(crate) at: Ino,
    /// Whether it was writable.
    pub(crate) write: bool,
    /// Whether the cell owned the volume.
    pub(crate) owner: bool,
    /// Whether it did and another cell ever could write there.
    pub(crate) written: bool,
}

/// A cell's views: its mounts and what is open through its live ones.
/// Boxed in [`Tables`], absent until the first mount.
#[derive(Debug, Default)]
pub(crate) struct Views {
    pub(crate) mounts: Vec<Option<Mount>>,
    /// Descriptions through live views ([`Target::View`] indexes it).
    pub(crate) open: Vec<Option<ViewFd>>,
    /// Live mount points decoded from a snapshot (format version 13), in
    /// the order of their inodes, each with whether it was writable and
    /// whether the cell owned its volume, until the kernel attaches a
    /// volume to it or forgets them ([`Tables::detached`]).
    pub(crate) detached: Vec<Detached>,
    /// What to open again on the volumes attached to those.
    pub(crate) reopen: Vec<Reopen>,
    /// In the tree of a volume on disk, which mounts nothing: its disk.
    pub(crate) disk: Option<Box<store::commit::Disk>>,
}

impl Views {
    /// Bytes a copy of it takes.
    pub(crate) fn size(&self) -> u64 {
        (size_of::<Self>()
            + size_of_val(&self.mounts[..])
            + size_of_val(&self.open[..])
            + size_of_val(&self.detached[..])
            + size_of_val(&self.reopen[..])) as u64
    }
}

impl Clone for Views {
    /// Shares the live views; a volume that is the cell's alone is copied,
    /// as its other files are.
    fn clone(&self) -> Self {
        let mut mounts = self.mounts.clone();
        let live = mounts.iter_mut().flatten().filter_map(|m| m.live.as_mut());
        for live in live.filter(|l| l.alone) {
            live.volume = live.volume.copy().expect("copied before");
        }
        let open = |f: &ViewFd| match &mounts[f.mount as usize] {
            Some(Mount { live: Some(l), .. }) if l.alone => ViewFd {
                volume: l.volume.clone(),
                locked: false,
                closed: false,
                ..*f
            },
            _ => f.clone(),
        };
        Self {
            open: self.open.iter().map(|f| f.as_ref().map(open)).collect(),
            mounts,
            detached: self.detached.clone(),
            reopen: self.reopen.clone(),
            disk: self.disk.clone(),
        }
    }
}

impl Views {
    /// What others share of the volumes that are the cell's alone, its own
    /// tables among those that do. A volume whose tables nobody shared since
    /// they were last used is copied for it, to be let go of at once.
    pub(crate) fn held(&self) -> Vec<HeldFiles> {
        let live = self.mounts.iter().flatten().filter_map(|m| m.live.as_ref());
        let mut held = Vec::new();
        for live in live.filter(|l| l.alone) {
            live.volume.tree(&mut |t| {
                held.extend(t.copy().shared.map(HeldFiles::whole));
            });
        }
        held
    }

    pub(crate) fn mount(&self, m: u32) -> &Mount {
        self.mounts[m as usize]
            .as_ref()
            .expect("mounts in use are valid")
    }

    /// The mount whose mount point is `ino`.
    pub(crate) fn at(&self, ino: Ino) -> Option<u32> {
        self.mounts
            .iter()
            .position(|m| m.as_ref().is_some_and(|m| m.at == ino))
            .map(|m| m as u32)
    }

    fn add_open(&mut self, file: ViewFd) -> u32 {
        match self.open.iter().position(Option::is_none) {
            Some(i) => {
                self.open[i] = Some(file);
                i as u32
            }
            None => {
                self.open.push(Some(file));
                (self.open.len() - 1) as u32
            }
        }
    }

    pub(crate) fn file(&self, slot: u32) -> Option<&ViewFd> {
        self.open[slot as usize].as_ref()
    }

    /// Whether a directory the cell shares may hold links.
    pub(crate) fn shares_links(&self) -> bool {
        let mut live = self.mounts.iter().flatten().filter_map(|m| m.live.as_ref());
        live.any(|l| l.owner && l.volume.linked())
    }
}

/// Where a path leads.
pub(crate) enum Route<'p> {
    /// Into the cell's own tree (snapshot views included).
    Own,
    /// Into live mount `mount`: `rest` from `base`, one of the volume's
    /// descriptors, or from the volume's root.
    View {
        mount: u32,
        base: Option<Fd>,
        rest: &'p [u8],
    },
}

/// `st_ino` of inode number `ino` (as `fstat` gives it) of the volume of
/// mount `m`: apart from the cell's own numbers and its other objects'.
fn view_ino(m: u32, ino: u64) -> u64 {
    ((u64::from(m) + 2) << 32) | ino
}

/// Bytes a copy of a directory's entries takes in the kernel's heap, its
/// names shared: nodes of 11 entries, at least 5 of them in use, in blocks
/// of 256 bytes, and one of 340 over at least 6 of those. And room for one
/// name more, and for the records of the directory and of a file in it.
pub(crate) fn copy_of(entries: &Entries) -> u64 {
    1024 + 64 * entries.len() as u64
}

/// Bytes the names of a directory's entries take.
pub(crate) fn names_of(entries: &Entries) -> u64 {
    entries.keys().map(|n| NAME_COST + n.len() as u64).sum()
}

impl Fs {
    /// The cell owns `volume`, a view it holds no grant on any more: from
    /// now on it has a copy of its own of it, as it is now, what it has open
    /// there and its working directory with it; and so has each copy of the
    /// cell. No tables are copied before their next use ([`Tree`]).
    /// Returns what it had open on `volume`, to close once every owner has
    /// its own. `Invalid` if it owns no such volume.
    ///
    /// `last` carries from one owner to the next the last tables more than
    /// one of them shares, before and after: forks that changed nothing yet
    /// go on sharing theirs.
    pub fn keep_own(&mut self, volume: &Volume, last: &mut Option<(Fs, Fs)>) -> Result<Parked> {
        if self.keep_shared(last) {
            return Ok(Parked(Vec::new()));
        }
        let before = (Arc::strong_count(&self.tables) > 1).then(|| self.clone());
        let open = (**self).keep_own(volume)?;
        if let Some(before) = before {
            *last = Some((before, self.clone()));
        }
        Ok(open)
    }

    /// [`keep_own`](Self::keep_own) for files that share the tables `last`
    /// carries: it copies nothing and leaves nothing to close. Returns
    /// whether they do.
    pub fn keep_shared(&mut self, last: &Option<(Fs, Fs)>) -> bool {
        let Some((_, after)) = last.as_ref().filter(|(b, _)| self.shares_with(b)) else {
            return false;
        };
        // Its names stay counted, or to count, as they were.
        self.tables = after.tables.clone();
        true
    }

    /// The files of a copy that holds none of its source's grants on views:
    /// each volume the source owns is the copy's own from now on, as in
    /// [`keep_own`](Self::keep_own), and what it receives is unmounted.
    /// Copies its tables if they are shared, and no file. Copies made at
    /// once get tables of their own first: what is open on a volume is
    /// opened again for each, which copies a tree a copy shares already.
    pub fn leave_views(&mut self) {
        let given = |m: &Mount| {
            let live = m.live.as_ref().filter(|l| !l.alone)?;
            Some((m.at, live.owner.then(|| live.volume.clone())))
        };
        let mounts = self.views().map_or(&[][..], |v| &v.mounts);
        let given: Vec<_> = mounts.iter().flatten().filter_map(given).collect();
        for (at, own) in given {
            match own {
                Some(volume) => drop((**self).keep_own(&volume).expect("in memory")),
                None => self.unmount_at(at).expect("mounted"),
            }
        }
    }

    /// These are the files of a copy of a cell: the directories that one
    /// shares have another cell that writes them from now on.
    pub fn is_a_copy(&self) {
        let mounts = self.views().map_or(&[][..], |v| &v.mounts);
        let live = mounts.iter().flatten().filter_map(|m| m.live.as_ref());
        for live in live.filter(|l| l.owner && !l.alone) {
            live.volume.set_written();
        }
    }

    /// From now on the volumes on disk mounted here are only read, through
    /// descriptors open for writing too (a copy's, design D8 of
    /// `add-volumes`). Files with none to write go on sharing their tables.
    pub fn only_read_volumes(&mut self) {
        let written = |m: &Mount| {
            let live = m.live.as_ref().filter(|l| l.write);
            live.is_some_and(|l| l.volume.0.stored)
        };
        let mounts = self.views().map_or(&[][..], |v| &v.mounts);
        if !mounts.iter().flatten().any(written) {
            return;
        }
        let views = self.views.as_mut().expect("just seen");
        for m in views.mounts.iter_mut().flatten().filter(|m| written(m)) {
            m.live.as_mut().expect("just seen").write = false;
        }
    }
}

/// Live mount `m` of `views`.
fn live_of(views: Option<&Views>, m: u32) -> &Live {
    let views = views.expect("routed to a live view");
    views.mount(m).live.as_ref().expect("a live mount")
}

impl Tables {
    pub(crate) fn views(&self) -> Option<&Views> {
        self.views.as_deref()
    }

    /// Where `path` from `dirfd` leads: a relative path from a directory in
    /// a live view stays in its volume, and a path reaching a live mount
    /// point goes on in its volume.
    pub(crate) fn route<'p>(&self, dirfd: Option<Fd>, path: &'p [u8]) -> Result<Route<'p>> {
        let Some(views) = self.views() else {
            return Ok(Route::Own);
        };
        if path.first() != Some(&b'/') {
            let slot = match dirfd {
                Some(fd) => match self.desc(fd)?.target {
                    Target::View(i) => Some(i),
                    Target::Revoked => return Err(Error::Io),
                    _ => None,
                },
                None => self.own.view_cwd,
            };
            if let Some(i) = slot {
                let file = views.file(i).ok_or(Error::Io)?;
                return Ok(Route::View {
                    mount: file.mount,
                    base: Some(file.fd),
                    rest: path,
                });
            }
        }
        if !views.mounts.iter().flatten().any(|m| m.live.is_some()) {
            return Ok(Route::Own);
        }
        let Ok(mut dir) = self.base(dirfd, path) else {
            return Ok(Route::Own);
        };
        let mut i = 0;
        loop {
            while path.get(i) == Some(&b'/') {
                i += 1;
            }
            let start = i;
            while i < path.len() && path[i] != b'/' {
                i += 1;
            }
            if start == i {
                return Ok(Route::Own);
            }
            let Ok(next) = self.step(dir, &path[start..i]) else {
                return Ok(Route::Own);
            };
            if let Some(m) = views.at(next).filter(|&m| views.mount(m).live.is_some()) {
                let rest = &path[i..];
                let rest = &rest[rest.iter().take_while(|&&b| b == b'/').count()..];
                return Ok(Route::View {
                    mount: m,
                    base: None,
                    rest: if rest.is_empty() { b"." } else { rest },
                });
            }
            dir = next;
        }
    }

    /// The snapshot view directory `dir` is in (its root or below).
    pub(crate) fn snapshot_of(&self, dir: Ino) -> Option<u32> {
        let views = self.views()?;
        let mut at = dir;
        loop {
            if let Some(m) = views.at(at).filter(|&m| views.mount(m).live.is_none()) {
                return Some(m);
            }
            match self.inode(at).node {
                Node::Dir { parent, .. } if at != ROOT && parent != at => at = parent,
                _ => return None,
            }
        }
    }

    /// Whether `ino` is a mount point, which neither moves nor goes.
    pub(crate) fn mount_root(&self, ino: Ino) -> bool {
        self.views().is_some_and(|v| v.at(ino).is_some())
    }

    /// The live-view file `fd` is open through: `None` for other
    /// descriptors, `Io` once its view is revoked.
    pub(crate) fn through(&self, fd: Fd) -> Result<Option<&ViewFd>> {
        match self.desc(fd)?.target {
            Target::View(i) => Ok(self.views().and_then(|v| v.file(i))),
            Target::Revoked => Err(Error::Io),
            _ => Ok(None),
        }
    }

    /// [`through`](Self::through), for the cell's own to keep there.
    pub(crate) fn through_mut(&mut self, fd: Fd) -> Result<Option<&mut ViewFd>> {
        let Target::View(slot) = self.desc(fd)?.target else {
            return Ok(None);
        };
        let views = self.views.as_mut();
        Ok(views.and_then(|v| v.open[slot as usize].as_mut()))
    }

    /// The live view's file that `fd`, open for writing, is open on, if it
    /// is open on one, what of the tables its change needs beside it, and
    /// whether the cell owns the volume.
    pub(crate) fn file_to_write(&mut self, fd: Fd) -> Result<Option<(&ViewFd, &mut Own, bool)>> {
        let Some(file) = self.through(fd)? else {
            return Ok(None);
        };
        self.may_write(fd, file)?;
        let Target::View(slot) = self.desc(fd)?.target else {
            return Ok(None);
        };
        let file = self.views.as_deref().and_then(|v| v.file(slot));
        let owner = file.is_some_and(|f| self.owns(f.mount));
        Ok(file.map(|file| (file, &mut self.own, owner)))
    }

    /// [`write_with`](Self::write_with) through a live view, within its
    /// volume's limit. Out of line: most writes are to a cell's own files.
    #[inline(never)]
    pub(crate) fn write_through(
        &mut self,
        fd: Fd,
        at: u64,
        len: usize,
        fill: impl FnOnce(&mut [u8]) -> bool,
    ) -> Result<Option<usize>> {
        let (file, own, owner) = self.file_to_write(fd)?.ok_or(Error::Io)?;
        let limit = &file.volume.0.limit;
        let done = file.change(own, owner, |t, fd| {
            match t.write_cost(fd, at).0 {
                0 => {}
                _ if t.disk().is_some() => return t.write_stored(fd, at, len, fill),
                more => Volume::room(t, limit, more)?,
            }
            t.write_with(fd, at, len, fill)
        });
        self.changed(done)
    }

    /// The result of [`Volume::change`], what it needs kept for the caller
    /// to ask for.
    pub(crate) fn changed<R>(
        &mut self,
        done: core::result::Result<Result<R>, Copies>,
    ) -> Result<R> {
        done.unwrap_or_else(|mut needs| {
            // What others hold of a volume is not the cell's to count.
            needs.list += core::mem::take(&mut needs.lent).min(1024);
            self.own.copies = needs;
            self.own.sharing.clear();
            Err(Error::NoMemory)
        })
    }

    /// Runs `f`, which reads, on the volume of live mount `m`.
    pub(super) fn read_volume<R>(&self, m: u32, f: impl FnOnce(&Tables) -> Result<R>) -> Result<R> {
        self.live(m).volume.read(|t| {
            t.disk_works()?;
            f(t)
        })
    }

    /// Runs `f` on the volume of live mount `m`: `ReadOnly` for a change
    /// through a read-only view, `NoSpace` if `grow` bytes more would pass
    /// the volume's limit, `NoMemory` without room for what it copies.
    pub(crate) fn in_volume<R>(
        &mut self,
        m: u32,
        change: bool,
        grow: u64,
        f: impl FnOnce(&mut Tables) -> Result<R>,
    ) -> Result<R> {
        let Self { views, own, .. } = self;
        let live = live_of(views.as_deref(), m);
        if change && !live.write {
            return Err(Error::ReadOnly);
        }
        let limit = &live.volume.0.limit;
        let done = live.volume.change(own, live.owner, |t| {
            t.disk_works()?;
            if change {
                t.admit_change()?;
            }
            if grow > 0 {
                Volume::room(t, limit, grow)?;
            }
            f(t)
        });
        self.changed(done)
    }

    pub(crate) fn live(&self, m: u32) -> &Live {
        live_of(self.views(), m)
    }

    /// Whether the cell owns the volume of live mount `m`.
    fn owns(&self, m: u32) -> bool {
        let mount = self.views().and_then(|v| v.mounts.get(m as usize));
        let live = mount.and_then(|x| x.as_ref()?.live.as_ref());
        live.is_some_and(|l| l.owner)
    }

    pub(crate) fn live_mut(&mut self, m: u32) -> &mut Live {
        let views = self.views.as_mut().expect("routed to a live view");
        let mount = views.mounts[m as usize].as_mut();
        mount.and_then(|m| m.live.as_mut()).expect("a live mount")
    }

    pub(crate) fn drop_view_slot(&mut self, slot: u32) {
        let file = self
            .views
            .as_mut()
            .and_then(|v| v.open[slot as usize].take());
        // It closes the volume's descriptor, outside its lock.
        if self.own.aside.is_some()
            && let Some(mut file) = file
        {
            let owner = self.owns(file.mount);
            file.close_aside(&mut self.own.aside, owner);
        }
    }

    /// Opens again what is open at `slot`, for another process of the crew.
    pub(crate) fn copy_view_slot(&mut self, slot: u32) -> u32 {
        let views = self.views.as_mut().expect("a live view");
        let file = views.file(slot).expect("open").clone();
        views.add_open(file)
    }

    /// Refuses an `openat` of `path` in a read-only view that would change
    /// it: `Exists` for a new file where there is one, and `ReadOnly` for
    /// any other change.
    pub(crate) fn without_change(
        &self,
        dirfd: Option<Fd>,
        path: &[u8],
        flags: OpenFlags,
    ) -> Result<()> {
        match self.lookup(dirfd, path) {
            Ok(_) if flags.create && flags.exclusive => Err(Error::Exists),
            // A directory is refused by `open` itself (`IsDir`).
            Ok(ino)
                if (flags.write || flags.truncate)
                    && !matches!(self.inode(ino).node, Node::Dir { .. }) =>
            {
                Err(Error::ReadOnly)
            }
            Err(Error::NotFound) if flags.create => {
                self.parent_of(dirfd, path)?;
                Err(Error::ReadOnly)
            }
            found => found.map(|_| ()),
        }
    }

    /// `openat` through live mount `m`.
    pub(crate) fn open_view(
        &mut self,
        m: u32,
        base: Option<Fd>,
        rest: &[u8],
        flags: OpenFlags,
        access: u32,
    ) -> Result<Fd> {
        let write = self.live(m).write;
        let change = write && (flags.write || flags.truncate || flags.create);
        let volume = self.live(m).volume.clone();
        let limit = &volume.0.limit;
        let fd = self.in_volume(m, change, 0, |t| {
            let rest = &*t.plain(base, rest, flags.follow(rest))?;
            if !write {
                t.makes_no_dir(base, rest, flags)?;
                t.without_change(base, rest, flags)?;
            }
            if flags.create && t.lookup(base, rest).is_err() {
                Volume::room(t, limit, NAME_COST)?;
            }
            t.open(base, rest, flags, access)
        })?;
        let file = ViewFd {
            mount: m,
            volume,
            fd,
            locked: false,
            closed: false,
        };
        let slot = self.views.get_or_insert_default().add_open(file);
        self.open_target(Target::View(slot), access, false)
    }

    pub(crate) fn stat_view(
        &self,
        m: u32,
        base: Option<Fd>,
        rest: &[u8],
        follow: bool,
    ) -> Result<Stat> {
        let mut stat = self.read_volume(m, |t| t.stat_with(base, rest, follow))?;
        stat.ino = view_ino(m, stat.ino);
        Ok(stat)
    }

    pub(crate) fn mkdir_view(&mut self, m: u32, base: Option<Fd>, rest: &[u8]) -> Result<()> {
        if !self.live(m).write {
            let new = OpenFlags {
                create: true,
                exclusive: true,
                ..OpenFlags::default()
            };
            return self.read_volume(m, |t| {
                t.without_change(base, &t.plain(base, rest, false)?, new)
            });
        }
        self.in_volume(m, true, NAME_COST, |t| t.mkdir(base, rest))
    }

    pub(crate) fn unlink_view(
        &mut self,
        m: u32,
        base: Option<Fd>,
        rest: &[u8],
        rmdir: bool,
    ) -> Result<()> {
        self.in_volume(m, true, 0, |t| t.unlink(base, rest, rmdir))
    }

    /// `rename` with a side in a live view: only within one volume.
    pub(crate) fn rename_view(
        &mut self,
        from: Route<'_>,
        to: Route<'_>,
        replace: bool,
    ) -> Result<()> {
        match (from, to) {
            (
                Route::View {
                    mount: a,
                    base: from_base,
                    rest: from,
                },
                Route::View {
                    mount: b,
                    base: to_base,
                    rest: to,
                },
            ) if a == b => self.in_volume(a, true, 0, |t| {
                t.rename_with(from_base, from, to_base, to, replace)
            }),
            _ => Err(Error::CrossDevice),
        }
    }

    /// `chdir` into live mount `m`.
    pub(crate) fn chdir_view(&mut self, m: u32, base: Option<Fd>, rest: &[u8]) -> Result<()> {
        let directory = OpenFlags {
            read: true,
            directory: true,
            ..OpenFlags::default()
        };
        let fd = self.in_volume(m, false, 0, |t| t.open(base, rest, directory, 0))?;
        let file = ViewFd {
            mount: m,
            volume: self.live(m).volume.clone(),
            fd,
            locked: false,
            closed: false,
        };
        let views = self.views.as_mut().expect("routed to a live view");
        let at = views.mount(m).at;
        let slot = views.add_open(file);
        let old = self.own.view_cwd.replace(slot);
        self.own.cwd = at;
        if let Some(old) = old {
            self.drop_view_slot(old);
        }
        Ok(())
    }

    /// Leaves a working directory in a live view (a `chdir` elsewhere).
    pub(crate) fn leave_view_cwd(&mut self) {
        if let Some(old) = self.own.view_cwd.take() {
            self.drop_view_slot(old);
        }
    }

    /// Where the working directory is inside its live view, if it is in one
    /// (from the volume's root, `/` for the root).
    pub(crate) fn view_cwd(&self) -> Option<Result<Vec<u8>>> {
        let views = self.views()?;
        let file = views.file(self.own.view_cwd?)?;
        Some(file.read(|t, fd| match t.desc(fd).map(|d| d.target) {
            Ok(Target::Inode(ino)) => t.path_of(ino),
            _ => Ok(b"/".to_vec()),
        }))
    }

    /// `fstat` of a descriptor opened through a live view.
    pub(crate) fn fstat_view(file: &ViewFd) -> Result<Option<Stat>> {
        let stat = file.read(|t, fd| {
            t.disk_works()?;
            t.fstat(fd)
        })?;
        Ok(stat.map(|s| Stat {
            ino: view_ino(file.mount, s.ino),
            ..s
        }))
    }

    /// [`entries_from`](Self::entries_from) of a directory opened through a
    /// live view: this cell's offset and place, the volume's entries.
    pub(crate) fn entries_of_view(
        &self,
        fd: Fd,
        start: u64,
        place: Option<&[u8]>,
        emit: &mut dyn FnMut(&DirEntry) -> bool,
    ) -> Result<(usize, Option<Vec<u8>>)> {
        let file = self.through(fd)?.ok_or(Error::NotDir)?;
        let m = file.mount;
        file.read(|t, vfd| {
            t.disk_works()?;
            let Target::Inode(ino) = t.desc(vfd)?.target else {
                return Err(Error::NotDir);
            };
            t.entries_from(ino, start, place, &mut |e| {
                emit(&DirEntry {
                    ino: view_ino(m, e.ino),
                    ..e.clone()
                })
            })
        })
    }

    /// Whether a write through `fd` must be durable: it has the status flag
    /// `dsync` and may be on a volume.
    #[inline]
    pub fn syncs(&self, fd: Fd, dsync: u32) -> bool {
        self.views.is_some() && self.desc(fd).is_ok_and(|d| d.flags & dsync != 0)
    }

    /// The commit after which every change so far to the volume `fd` is open
    /// on is durable: its mount and number, for
    /// [`is_durable`](Self::is_durable); `None` if they all are, or `fd` is
    /// on no disk. A writable view asks for the commit, a read-only one
    /// waits until it comes by itself.
    pub fn sync(&self, fd: Fd) -> Result<Option<(u32, u64)>> {
        let Some(file) = self.through(fd)? else {
            return Ok(None);
        };
        if !file.stored() {
            return Ok(None);
        }
        let (mount, write) = (file.mount, self.live(file.mount).write);
        file.with(|t, _| {
            t.disk_works()?;
            let number = t.sync_disk(write);
            Ok((number > t.durable()).then_some((mount, number)))
        })
    }

    /// Whether commit `number` of the volume mounted as `mount` is durable;
    /// `Io` if it never will be: the disk failed, or the view is revoked.
    pub fn is_durable(&self, mount: u32, number: u64) -> Result<bool> {
        let live = self
            .views()
            .and_then(|v| v.mounts.get(mount as usize)?.as_ref()?.live.as_ref())
            .ok_or(Error::Io)?;
        live.volume.read(|t| match t.durable() >= number {
            true => Ok(true),
            false => t.disk_works().map(|()| false),
        })
    }

    /// Forgets the detached points but those numbered `kept`, which are then
    /// numbered in their order, as in the next encoding.
    pub fn keep_detached(&mut self, kept: &[usize]) {
        let Some(views) = self.views.as_mut().filter(|_| !kept.is_empty()) else {
            return self.clear_detached();
        };
        let mut n = 0..;
        views
            .detached
            .retain(|_| n.next().is_some_and(|i| kept.contains(&i)));
        let (detached, reopen) = (&views.detached, &mut views.reopen);
        reopen.retain(|r| detached.binary_search_by_key(&r.at, |d| d.at).is_ok());
    }

    /// Whether a volume on disk is mounted.
    pub fn on_disk(&self) -> bool {
        self.views().is_some_and(|v| {
            let mut live = v.mounts.iter().flatten().filter_map(|m| m.live.as_ref());
            live.any(|l| l.volume.0.stored)
        })
    }

    /// Bytes a copy of these tables copies of volumes it has files open on,
    /// for a descriptor of its own on each.
    pub(crate) fn volumes_cost(&self) -> u64 {
        self.views().map_or(0, |v| {
            let live = |(m, x): (usize, &Option<Mount>)| {
                let live = x.as_ref()?.live.as_ref().filter(|l| !l.alone)?;
                let open = v.open.iter().flatten().any(|f| f.mount == m as u32);
                open.then(|| live.volume.cost())
            };
            v.mounts.iter().enumerate().filter_map(live).sum()
        })
    }

    /// The sum of `of` over the volumes this cell owns.
    pub(crate) fn owned_volumes(&self, of: impl Fn(&Tables) -> u64) -> u64 {
        self.views().map_or(0, |v| {
            v.mounts
                .iter()
                .flatten()
                .filter_map(|m| m.live.as_ref().filter(|l| l.owner))
                .map(|l| l.volume.read(|t| of(t)))
                .sum()
        })
    }

    /// [`Volume::charged`] of the volumes this cell owns.
    pub(crate) fn volumes_charged(&self) -> u64 {
        let mounts = self.views().map_or(&[][..], |v| &v.mounts);
        let live = mounts.iter().flatten().filter_map(|m| m.live.as_ref());
        (live.filter(|l| l.owner)).map(|l| l.volume.charged()).sum()
    }

    /// The volumes that are this cell's alone.
    pub(crate) fn alone_volumes(&self) -> impl Iterator<Item = &Volume> {
        let mounts = self.views().map_or(&[][..], |v| &v.mounts);
        let live = mounts.iter().flatten().filter_map(|m| m.live.as_ref());
        live.filter(|l| l.owner && l.alone).map(|l| &l.volume)
    }

    /// The absolute path of directory `ino` (`/` for the root), written from
    /// its end: `NameTooLong` if it takes [`PATH_MAX`] bytes or more, the
    /// zero byte at its end counted.
    pub(crate) fn path_of(&self, ino: Ino) -> Result<Vec<u8>> {
        if ino == dev::DEV {
            return Ok(b"/dev".to_vec());
        }
        let mut path = vec![b'/'; PATH_MAX - 1];
        let (mut start, mut at) = (path.len(), ino);
        while at != ROOT {
            let Node::Dir { parent, .. } = self.inode(at).node else {
                break;
            };
            let Node::Dir { entries, .. } = &self.inode(parent).node else {
                break;
            };
            let name = entries.iter().find(|&(_, &i)| i == at);
            let name = name.map_or(&[][..], |(n, _)| n);
            let to = start;
            start = (to.checked_sub(name.len() + 1)).ok_or(Error::NameTooLong)?;
            path[start + 1..to].copy_from_slice(name);
            if parent == at {
                break;
            }
            at = parent;
        }
        path.drain(..start.min(PATH_MAX - 2));
        Ok(path)
    }

    /// Takes the directory `path` and everything under it for a snapshot
    /// view: directory records copied, file records and blocks shared.
    /// Unix socket names are left out, and a live mount inside is its empty
    /// mount point. `Busy` for a subtree holding `/run/rhizo`.
    pub fn snapshot(&self, path: &[u8]) -> Result<Subtree> {
        let path = &*self.plain(None, path, true)?;
        if let Route::View { mount, base, rest } = self.route(None, path)? {
            return self.read_volume(mount, |t| t.snapshot_in(base, &t.plain(base, rest, true)?));
        }
        self.snapshot_in(None, path)
    }

    fn snapshot_in(&self, dirfd: Option<Fd>, path: &[u8]) -> Result<Subtree> {
        if self.disk().is_some() {
            return Err(Error::Invalid); // its data is not in memory
        }
        let root = self.lookup(dirfd, path)?;
        if !matches!(self.inode(root).node, Node::Dir { .. }) {
            return Err(Error::NotDir);
        }
        if self.holds_rhizo(root) || root == dev::DEV {
            return Err(Error::Busy);
        }
        // Breadth first, each record numbered by its place in the queue.
        let mut out = Vec::new();
        let mut queue = vec![(root, 0)];
        while out.len() < queue.len() {
            let (ino, parent) = queue[out.len()];
            let number = out.len() as Ino;
            let held = self.inodes[ino as usize]
                .as_ref()
                .expect("inode numbers in use are valid");
            let Node::Dir { entries, .. } = &held.node else {
                out.push(Arc::clone(held));
                continue;
            };
            let mut copied = BTreeMap::new();
            for (name, &child) in entries {
                let node = &self.inode(child).node;
                if matches!(node, Node::Dir { .. } | Node::File(_) | Node::Link(_)) {
                    copied.insert(name.clone(), queue.len() as Ino);
                    queue.push((child, number));
                }
            }
            out.push(Arc::new(Inode {
                links: 1,
                node: Node::Dir {
                    entries: copied,
                    parent,
                },
            }));
        }
        Ok(Subtree(out))
    }

    /// The directory and name of a mount point at `at`, and the empty
    /// directory there if there is one (else its parent must exist):
    /// refused inside a view or `/run/rhizo`, and on a view's mount point.
    fn mount_point<'p>(&self, at: &'p [u8]) -> Result<(Ino, &'p [u8], Option<Ino>)> {
        if let Route::View { .. } = self.route(None, at)? {
            return Err(Error::Invalid);
        }
        let (dir, name) = self.parent_of(None, at)?;
        let name = name.ok_or(Error::Exists)?;
        if self.kept_dir(dir) || self.snapshot_of(dir).is_some() {
            return Err(Error::ReadOnly);
        }
        let Node::Dir { entries, .. } = &self.inode(dir).node else {
            return Err(Error::NotDir);
        };
        let Some(ino) = self.named(dir, entries, name) else {
            return Ok((dir, name, None));
        };
        if ino == dev::DEV {
            return Err(Error::ReadOnly);
        }
        match &self.inode(ino).node {
            Node::Dir { entries, .. } if entries.is_empty() && !self.mount_root(ino) => {
                Ok((dir, name, Some(ino)))
            }
            _ => Err(Error::Exists),
        }
    }

    fn add_mount(&mut self, mount: Mount) -> u32 {
        if let Some(live) = mount.live.as_ref().filter(|l| l.write && !l.owner) {
            live.volume.set_written();
        }
        let views = self.views.get_or_insert_default();
        self.shares |= mount.live.as_ref().is_some_and(|l| l.owner);
        match views.mounts.iter().position(Option::is_none) {
            Some(i) => {
                views.mounts[i] = Some(mount);
                i as u32
            }
            None => {
                views.mounts.push(Some(mount));
                (views.mounts.len() - 1) as u32
            }
        }
    }

    /// Mounts snapshot view `view` at `at` (a new directory, or an empty one
    /// it replaces), read-only; its
    /// file blocks stay shared with its source. `NoSpace` if the cell has
    /// no room for its files and directories, or for its data.
    pub fn mount_snapshot(&mut self, at: &[u8], view: &Subtree) -> Result<()> {
        let at = &*self.plain(None, at, true)?;
        let (dir, name, there) = self.mount_point(at)?;
        let free = self.inodes.iter().filter(|i| i.is_none()).count()
            + INODES_MAX.saturating_sub(self.inodes.len());
        let held = File::held_among(&view.0, self.account);
        if free < view.0.len()
            || self.used + self.apart + held.blocks + held.apart > DATA_MAX / BLOCK as u64
        {
            return Err(Error::NoSpace);
        }
        self.may_change(&[dir])?;
        if there.is_some() {
            self.unasked(|t| t.unlink(None, at, true))?;
        }
        // Numbers first, then the records, directories renumbered.
        let mut numbers = Vec::with_capacity(view.0.len());
        for _ in &view.0 {
            let placeholder = Inode {
                links: 1,
                node: Node::Socket(0),
            };
            numbers.push(self.alloc_inode(placeholder)?);
        }
        for (i, record) in view.0.iter().enumerate() {
            let record = match &record.node {
                Node::Dir { entries, parent } => {
                    self.names += names_of(entries);
                    Arc::new(Inode {
                        links: 1,
                        node: Node::Dir {
                            entries: entries
                                .iter()
                                .map(|(n, &c)| (n.clone(), numbers[c as usize]))
                                .collect(),
                            parent: if i == 0 {
                                dir
                            } else {
                                numbers[*parent as usize]
                            },
                        },
                    })
                }
                node => {
                    self.targets += links::target_of(node);
                    Arc::clone(record)
                }
            };
            self.inodes[numbers[i] as usize] = Some(record);
        }
        self.take_in(held);
        self.link(dir, name, numbers[0]);
        self.add_mount(Mount {
            at: numbers[0],
            live: None,
        });
        Ok(())
    }

    /// Shares the directory `path` as a live view and returns its volume.
    /// The first time, the directory and everything under it move into a
    /// new volume, behind the lock `lock` makes, mounted back at the same
    /// path; descriptions of them and a working directory there follow.
    /// After that, the same volume. Refused for the root, a subtree holding
    /// `/run/rhizo` or a view, or a view's mount (`Busy`), one holding a
    /// Unix socket name (`Invalid`), and in a snapshot view (`ReadOnly`).
    pub fn share(
        &mut self,
        path: &[u8],
        lock: impl FnOnce(Tables) -> Box<dyn Lock>,
    ) -> Result<Volume> {
        let path = &*self.plain(None, path, true)?;
        let root = match self.route(None, path)? {
            Route::View { mount, rest, .. } => {
                let views = self.views.as_mut().expect("routed to a live view");
                let live = views.mounts[mount as usize].as_mut();
                return match live.and_then(|m| m.live.as_mut()) {
                    Some(live) if live.owner && rest == b"." => {
                        live.alone = false;
                        Ok(live.volume.clone())
                    }
                    _ => Err(Error::Busy),
                };
            }
            Route::Own => self.lookup(None, path)?,
        };
        Ok(self.share_at(root, lock)?.1)
    }

    /// [`share`](Self::share) of directory `root` of these tables, not shared
    /// yet: its mount and its volume.
    fn share_at(
        &mut self,
        root: Ino,
        lock: impl FnOnce(Tables) -> Box<dyn Lock>,
    ) -> Result<(u32, Volume)> {
        if !matches!(self.inode(root).node, Node::Dir { .. }) {
            return Err(Error::NotDir);
        }
        if self.snapshot_of(root).is_some() {
            return Err(Error::ReadOnly);
        }
        if root == ROOT || self.holds_rhizo(root) || root == dev::DEV {
            return Err(Error::Busy);
        }
        // The subtree breadth first: its place is its number in the volume.
        let mut moved = vec![root];
        let mut number = vec![None; self.inodes.len()];
        number[root as usize] = Some(ROOT);
        let mut next = 0;
        while next < moved.len() {
            match &self.inode(moved[next]).node {
                Node::Dir { entries, .. } => {
                    for &child in entries.values() {
                        number[child as usize] = Some(moved.len() as Ino);
                        moved.push(child);
                    }
                }
                Node::File(_) | Node::Link(_) => {}
                Node::Stored(_) | Node::Socket(_) | Node::Kept(_) | Node::Device(_) => {
                    return Err(Error::Invalid);
                }
            }
            next += 1;
        }
        if self.views().is_some_and(|v| {
            v.mounts
                .iter()
                .flatten()
                .any(|m| number[m.at as usize].is_some())
        }) {
            return Err(Error::Busy);
        }
        // Its locks would be between cells (change `add-file-locks`, 2.1).
        if moved.iter().any(|&ino| self.is_locked(ino)) {
            return Err(Error::Busy);
        }
        let renumber = |ino: Ino| number[ino as usize].expect("in the subtree");
        let mut tree = Tables::new();
        tree.account = self.account;
        tree.own.fd_limit = u32::MAX;
        tree.opened = Some(Box::default());
        tree.inodes.clear();
        let mut inner_names = 0;
        for &ino in &moved {
            let held = self.inodes[ino as usize].as_ref().expect("in use");
            let record = match &held.node {
                Node::Dir { entries, parent } => {
                    let names = names_of(entries);
                    tree.names += names;
                    if ino != root {
                        inner_names += names;
                    }
                    Arc::new(Inode {
                        links: 1,
                        node: Node::Dir {
                            entries: entries
                                .iter()
                                .map(|(n, &c)| (n.clone(), renumber(c)))
                                .collect(),
                            parent: if ino == root { ROOT } else { renumber(*parent) },
                        },
                    })
                }
                node => {
                    if let Node::File(f) = node {
                        tree.take_in(f.held(tree.account));
                    }
                    tree.targets += links::target_of(node);
                    Arc::clone(held)
                }
            };
            tree.inodes.push(Some(record));
        }
        // Descriptions of the subtree (its root included) and a working
        // directory in it: the volume opens them for this cell.
        let mut follow = Vec::new();
        for (d, slot) in self.descs.iter().enumerate() {
            if let Some(Desc {
                target: Target::Inode(ino),
                flags,
                ..
            }) = slot
                && let Some(n) = number.get(*ino as usize).copied().flatten()
            {
                let held = tree.new_desc(Target::Inode(n), *flags);
                follow.push((Some(d), tree.new_fd(held, 0, false)?));
            }
        }
        if let Some(n) = number.get(self.own.cwd as usize).copied().flatten() {
            let held = tree.new_desc(Target::Inode(n), 0);
            follow.push((None, tree.new_fd(held, 0, false)?));
        }
        let holes = self.holes;
        // The subtree leaves this tree; its root stays, empty, as the
        // mount point.
        for &ino in &moved[1..] {
            if let Node::File(f) = &self.inode(ino).node {
                self.let_go(f.held(self.account));
            }
            self.targets -= links::target_of(&self.inode(ino).node);
            self.empty(ino);
        }
        (tree.gaps, tree.holes) = (tree.holes - (holes - self.holes), holes - self.holes);
        if let Node::Dir { entries, .. } = &mut self.inode_mut(root).node {
            let names = names_of(entries);
            entries.clear();
            self.names -= names + inner_names;
        }
        let volume = Volume(Arc::new(Shared {
            linked: AtomicBool::new(tree.targets > 0),
            written: AtomicBool::new(false),
            tree: lock(tree),
            limit: AtomicU64::new(u64::MAX),
            stored: false,
        }));
        let m = self.add_mount(Mount {
            at: root,
            live: Some(Live {
                volume: volume.clone(),
                write: true,
                owner: true,
                alone: false,
                locker: None,
            }),
        });
        let views = self.views.as_mut().expect("just mounted");
        for (d, fd) in follow {
            let slot = views.add_open(ViewFd {
                mount: m,
                volume: volume.clone(),
                fd,
                locked: false,
                closed: false,
            });
            match d.and_then(|d| self.descs[d].as_mut()) {
                Some(desc) => desc.target = Target::View(slot),
                None => {
                    self.own.view_cwd = Some(slot);
                    self.own.cwd = root;
                }
            }
        }
        Ok((m, volume))
    }

    /// [`Fs::keep_own`] of these tables.
    fn keep_own(&mut self, volume: &Volume) -> Result<Parked> {
        let views = self.views().ok_or(Error::Invalid)?;
        let mut mounts = views.mounts.iter().enumerate();
        let m = mounts
            .find_map(|(m, x)| {
                let live = x.as_ref()?.live.as_ref()?;
                (live.owner && live.volume.same(volume)).then_some(m as u32)
            })
            .ok_or(Error::Invalid)?;
        let own = volume.copy().ok_or(Error::Invalid)?;
        self.lose_locks(Some(m)); // against the others, who are gone
        let live = self.live_mut(m);
        live.volume = own;
        live.alone = true;
        let volume = live.volume.clone();
        let views = self.views.as_mut().expect("just seen");
        let mut old = Vec::new();
        for file in views.open.iter_mut().flatten().filter(|f| f.mount == m) {
            let own = ViewFd {
                volume: volume.clone(),
                locked: false,
                closed: false,
                ..*file
            };
            old.push(Some(core::mem::replace(file, own)));
        }
        Ok(Parked(old))
    }

    /// Mounts live view `volume` at `at` (an empty directory, made if
    /// missing), read-only or read-write.
    pub fn mount_live(&mut self, at: &[u8], volume: &Volume, write: bool) -> Result<()> {
        let at = &*self.plain(None, at, true)?;
        let ino = match self.mount_point(at)? {
            (_, _, Some(ino)) => ino,
            (dir, name, None) => {
                let ino = self.alloc_inode(Inode {
                    links: 1,
                    node: Node::Dir {
                        entries: BTreeMap::new(),
                        parent: dir,
                    },
                })?;
                self.link(dir, name, ino);
                ino
            }
        };
        self.add_mount(Mount {
            at: ino,
            live: Some(Live {
                volume: volume.clone(),
                write,
                owner: false,
                alone: false,
                locker: None,
            }),
        });
        Ok(())
    }

    /// The mount point of live mount `mount`: what names it in a snapshot.
    pub fn mount_point_of(&self, mount: u32) -> Option<u32> {
        let mount = self.views()?.mounts.get(mount as usize)?.as_ref()?;
        mount.live.as_ref().map(|_| mount.at)
    }

    /// As [`sync`](Self::sync) of the volume attached at the detached point
    /// `at` (an inode, as [`mount_point_of`](Self::mount_point_of) gives
    /// it), durable or not: for a call that waited for a commit when the
    /// snapshot was taken. `Io` if none is attached there.
    pub fn sync_again(&self, at: u32) -> Result<(u32, u64)> {
        let m = self.views().and_then(|v| v.at(at)).ok_or(Error::Io)?;
        let live = self.views().and_then(|v| v.mount(m).live.as_ref());
        let live = live.ok_or(Error::Io)?;
        live.volume.with(|t| {
            t.disk_works()?;
            Ok((m, t.sync_disk(live.write)))
        })
    }

    /// Kernel memory that what [`park`](Self::park) takes out keeps in use.
    pub fn parked_cost(&self) -> u64 {
        self.views().map_or(0, |v| v.open.len() as u64 * OPEN_COST)
    }

    /// Takes out what the cell, captured and about to end, has open on
    /// volumes on disk, to hold it open: nothing is allocated. What was open
    /// through any view is [revoked](Self::revoke) here.
    pub fn park(&mut self) -> Parked {
        let Some(views) = self.views.as_mut() else {
            return Parked(Vec::new());
        };
        let mut open = core::mem::take(&mut views.open);
        self.own.view_cwd = None;
        for desc in self.descs.iter_mut().flatten() {
            if let Target::View(slot) = desc.target {
                desc.target = match &open[slot as usize] {
                    Some(f) if desc.flags & PLACE != 0 => Target::Inode(views.mount(f.mount).at),
                    _ => Target::Revoked,
                };
            }
        }
        open.retain(|f| f.as_ref().is_some_and(|f| f.node().is_some()));
        Parked(open)
    }

    /// `ReadOnly` if `fd`, open for writing through the live view of `file`,
    /// may not write: the view's right counts, not only the descriptor's
    /// flags, which may come from a snapshot.
    pub(crate) fn may_write(&self, fd: Fd, file: &ViewFd) -> Result<()> {
        match self.live(file.mount).write || self.desc(fd)?.flags & 3 == 0 {
            true => Ok(()),
            false => Err(Error::ReadOnly),
        }
    }

    /// The live mounts of the cell, in the order of their mount points'
    /// inodes (the order a snapshot lists them in, format version 13): the
    /// place of `volume` among them, if the cell mounts it.
    pub fn live_mount(&self, volume: &Volume) -> Option<usize> {
        let views = self.views()?;
        let mut live: Vec<&Mount> = views
            .mounts
            .iter()
            .flatten()
            .filter(|m| m.live.is_some())
            .collect();
        live.sort_by_key(|m| m.at);
        live.iter()
            .position(|m| m.live.as_ref().is_some_and(|l| l.volume.same(volume)))
    }

    /// The detached point `at`, if it is one.
    pub(crate) fn detached_at(&self, at: Ino) -> Option<Detached> {
        let points = &self.views()?.detached; // in the order of inodes
        let i = points.binary_search_by_key(&at, |d| d.at).ok()?;
        Some(points[i])
    }

    /// Whether `at` is the detached point of a view the cell received.
    pub fn is_received(&self, at: u32) -> bool {
        self.detached_at(at).is_some_and(|d| !d.owner)
    }

    /// The live mount points of files decoded from a snapshot (format
    /// version 13), in the order of [`live_mount`](Self::live_mount) when
    /// it was taken: each path (empty for one too long to give), whether it
    /// was writable and whether the
    /// cell owned its volume. Until the kernel attaches a volume to one
    /// ([`attach`](Self::attach)) it is a plain directory, holding the
    /// volume's files as they were if the cell owned it, empty otherwise.
    pub fn detached(&self) -> Vec<(Vec<u8>, bool, bool)> {
        self.views().map_or(Vec::new(), |v| {
            v.detached
                .iter()
                .map(|d| (self.path_of(d.at).unwrap_or_default(), d.write, d.owner))
                .collect()
        })
    }

    /// Mounts `volume` at detached point `index` (of
    /// [`detached`](Self::detached)) as it was, written only if `write` too:
    /// the files decoded there for its owner go, the volume's take their
    /// place. `Invalid` for no such point, or an owner's of a volume on
    /// disk, which has none; `Exists` for one already attached, `Busy` for
    /// another's mount point holding files.
    pub fn attach(&mut self, index: usize, volume: &Volume, write: bool) -> Result<()> {
        let views = self.views().ok_or(Error::Invalid)?;
        let &Detached {
            at,
            write: wrote,
            owner,
            written,
        } = views.detached.get(index).ok_or(Error::Invalid)?;
        if owner && volume.stored().is_some() {
            return Err(Error::Invalid);
        }
        if views.at(at).is_some() {
            return Err(Error::Exists);
        }
        match &self.inode(at).node {
            Node::Dir { entries, .. } if !owner && !entries.is_empty() => return Err(Error::Busy),
            _ => {}
        }
        if written {
            volume.set_written();
        }
        let cwd_here = self.own.cwd == at;
        if owner {
            self.drop_snapshot(at);
        }
        let m = self.add_mount(Mount {
            at,
            live: Some(Live {
                volume: volume.clone(),
                write: write && wrote,
                owner,
                alone: false,
                locker: None,
            }),
        });
        if cwd_here || self.own.cwd == at {
            self.chdir_view(m, None, b".")?;
        }
        self.reopen(at, m, volume);
        Ok(())
    }

    /// Opens again on `volume`, attached as mount `m` at `at`, what was open
    /// there; what is no longer that node stays revoked.
    fn reopen(&mut self, at: Ino, m: u32, volume: &Volume) {
        let views = self.views.as_mut().expect("just mounted");
        let here: Vec<Reopen> = views.reopen.extract_if(.., |r| r.at == at).collect();
        for r in here {
            let flags = match r.desc {
                Some(d) => match &self.descs[d as usize] {
                    Some(d) => d.flags,
                    None => continue,
                },
                None => 0,
            };
            let node = |t: &mut Tables| t.open_node(r.ino, r.made, flags, r.desc.is_none());
            let Some(fd) = volume.with(node) else {
                continue;
            };
            let views = self.views.as_mut().expect("mounted");
            let slot = views.add_open(ViewFd {
                mount: m,
                volume: volume.clone(),
                fd,
                locked: false,
                closed: false,
            });
            match r.desc.and_then(|d| self.descs[d as usize].as_mut()) {
                Some(desc) => desc.target = Target::View(slot),
                None => {
                    if let Some(old) = self.own.view_cwd.replace(slot) {
                        self.drop_view_slot(old);
                    }
                }
            }
        }
    }

    /// In a volume's own tree: a descriptor on node `ino` if it is on disk
    /// and commit `made` made that node (a directory, for `dir`).
    fn open_node(&mut self, ino: Ino, made: u64, flags: u32, dir: bool) -> Option<Fd> {
        let there = self.inodes.get(ino as usize)?.as_deref()?;
        let is_dir = matches!(there.node, Node::Dir { .. });
        if self.disk()?.made(ino)? != made || dir && !is_dir {
            return None;
        }
        let desc = self.new_desc(Target::Inode(ino), flags);
        self.new_fd(desc, 0, false).ok()
    }

    /// The detached points, by number, that hold links and are the cell's
    /// own where another cell ever could write: the links may be that
    /// cell's, so the points stay marked in every form of these files.
    pub fn marked(&self) -> Vec<usize> {
        let points = self.views().map_or(&[][..], |v| &v.detached);
        let marked = (points.iter().enumerate()).filter(|(_, d)| d.written && self.links_in(d.at));
        marked.map(|(i, _)| i).collect()
    }

    /// Whether a link is below directory `at` of these tables.
    fn links_in(&self, at: Ino) -> bool {
        let mut dirs = match self.targets {
            0 => return false,
            _ => vec![at],
        };
        while let Some(dir) = dirs.pop() {
            let Node::Dir { entries, .. } = &self.inode(dir).node else {
                continue;
            };
            for &child in entries.values() {
                match &self.inode(child).node {
                    Node::Link(_) => return true,
                    Node::Dir { .. } => dirs.push(child),
                    _ => {}
                }
            }
        }
        false
    }

    /// Forgets the detached points left (a cell loaded from bytes, or
    /// whose views went meanwhile): each stays a plain directory, or, if
    /// [`marked`](Self::marked), a volume of the cell alone behind the lock
    /// `lock` makes, where links do not lead out.
    pub fn forget_detached(&mut self, lock: impl Fn(Tables) -> Box<dyn Lock>) {
        let marked = self.marked();
        let views = self.views().map_or(&[][..], |v| &v.detached);
        let marked: Vec<Ino> = marked.into_iter().map(|i| views[i].at).collect();
        for at in marked {
            // Refused only for a socket's name or a lock in it, which no
            // saved cell has in a directory it shares: such a file was made
            // by hand, and gets a plain directory, as if it did not say so.
            if let Ok((mount, volume)) = self.share_at(at, &lock) {
                volume.set_written();
                self.live_mut(mount).alone = true;
            }
        }
        self.clear_detached();
    }

    /// Forgets the detached points left: each stays a plain directory.
    fn clear_detached(&mut self) {
        if let Some(views) = self.views.as_mut() {
            views.detached.clear();
            views.reopen.clear();
            // Nothing else mounted: paths take the way of a cell without
            // views again.
            if views.mounts.iter().all(Option::is_none) && views.open.iter().all(Option::is_none) {
                self.views = None;
            }
        }
    }

    /// Revokes the view mounted at `at`: the mount point stays, an empty
    /// directory, and descriptors opened through the view fail with `EIO`
    /// (a snapshot view's files and directories go). `Invalid` if no view
    /// is mounted there, `Busy` for the volume of the owner's own files.
    pub fn unmount(&mut self, at: &[u8]) -> Result<()> {
        let at = &*self.plain(None, at, true)?;
        let ino = self.lookup(None, at)?;
        self.unmount_at(ino)
    }

    /// Revokes the live view of `volume` the cell mounts, as
    /// [`unmount`](Self::unmount) does at its mount point: `Invalid` if it
    /// mounts none, `Busy` if the volume is its own.
    pub fn unmount_live(&mut self, volume: &Volume) -> Result<()> {
        let at = self
            .views()
            .and_then(|v| {
                v.mounts
                    .iter()
                    .flatten()
                    .find(|m| m.live.as_ref().is_some_and(|l| l.volume.same(volume)))
            })
            .ok_or(Error::Invalid)?
            .at;
        self.unmount_at(at)
    }

    /// Whether files decoded from a snapshot still have live mount points
    /// no volume was attached to ([`detached`](Self::detached)).
    pub fn has_detached(&self) -> bool {
        self.views().is_some_and(|v| !v.detached.is_empty())
    }

    /// [`unmount`](Self::unmount) of the view mounted at inode `ino`.
    fn unmount_at(&mut self, ino: Ino) -> Result<()> {
        let m = self.views().and_then(|v| v.at(ino)).ok_or(Error::Invalid)?;
        match self.views().expect("mounted").mount(m).live.as_ref() {
            Some(live) if live.owner => return Err(Error::Busy),
            Some(_) => {}
            None => self.drop_snapshot(ino),
        }
        self.revoke(m, |_, _| true);
        let views = self.views.as_mut().expect("mounted");
        views.mounts[m as usize] = None;
        Ok(())
    }

    /// Closes the files of live mount `m` that `lost` says, by slot; what was
    /// open through them fails with `Io` from now on, and a process that works
    /// in one does so at the mount point.
    pub(crate) fn revoke(&mut self, m: u32, lost: impl Fn(u32, &ViewFd) -> bool) {
        let Some(views) = self.views.as_mut() else {
            return;
        };
        let at = views.mount(m).at;
        for (slot, file) in (0..).zip(&mut views.open) {
            // Dropped, it closes the volume's descriptor.
            file.take_if(|f| f.mount == m && lost(slot, f));
        }
        if (self.own.view_cwd).is_some_and(|c| views.open[c as usize].is_none()) {
            self.own.view_cwd = None;
        }
        for desc in self.descs.iter_mut().flatten() {
            if let Target::View(i) = desc.target
                && views.open[i as usize].is_none()
            {
                desc.target = match desc.flags & PLACE {
                    0 => Target::Revoked,
                    _ => Target::Inode(at),
                };
            }
        }
    }

    /// Empties snapshot view root `root`: what is under it goes, and
    /// descriptions of it or below fail with `EIO` from now on.
    fn drop_snapshot(&mut self, root: Ino) {
        let mut gone = vec![root];
        let mut next = 0;
        while next < gone.len() {
            if let Node::Dir { entries, .. } = &self.inode(gone[next]).node {
                gone.extend(entries.values().copied());
            }
            next += 1;
        }
        for desc in self.descs.iter_mut().flatten() {
            if let Target::Inode(ino) = desc.target
                && gone.contains(&ino)
            {
                desc.target = match desc.flags & PLACE {
                    0 => Target::Revoked,
                    _ => Target::Inode(root),
                };
            }
        }
        if gone.contains(&self.own.cwd) {
            self.own.cwd = root;
        }
        for &ino in &gone {
            match &self.inode(ino).node {
                Node::Dir { entries, .. } => self.names -= names_of(entries),
                Node::File(f) => {
                    self.let_go(f.held(self.account));
                }
                Node::Link(target) => self.targets -= target.len() as u64,
                Node::Stored(_) | Node::Socket(_) | Node::Kept(_) | Node::Device(_) => {}
            }
            if ino != root {
                self.empty(ino);
            }
        }
        if let Node::Dir { entries, .. } = &mut self.inode_mut(root).node {
            entries.clear();
        }
    }
}
