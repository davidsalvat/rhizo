//! The file system of a cell (spec `files`, design D1–D3 of
//! `add-cell-files`): in memory, private to the cell, shared copy-on-write
//! with its forks, and encodable into its snapshots. It also holds the
//! cell's other open objects: pipes, event counters and `epoll` instances,
//! and the handles of its sockets, which live in the kernel (design D1 of
//! `add-sockets-and-poll`).
//!
//! The inode table holds reference-counted inodes; a regular file is a size
//! and a list of reference-counted 4 KiB blocks. Cloning an [`Fs`] (a fork)
//! costs one count per inode; a later change makes private only what it
//! touches (`Arc::make_mut`). Nothing here reads a clock or touches hardware.
//!
//! A cell's tree can hold views of another's files (module `view`): copies
//! of a subtree, or volumes shared with their owner.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod aside;
mod codec;
mod content;
mod copies;
mod counted;
mod crew;
mod descriptors;
mod dev;
mod edges;
mod io;
mod leaving;
mod links;
mod locks;
mod names;
mod outside;
mod program;
mod rhizo;
mod room;
pub mod store;
mod view;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Bound;
use counted::{Account, Content, Sum};
use rhizo_hal::index;

use aside::{Aside, empty_block};
pub use codec::Base;
pub use codec::DecodeError;
pub use copies::{Copies, Fs};
pub use counted::Uncounted;
pub use crew::{Crew, CrewLock, Files, Process, Spot};
pub use dev::Device;
pub use io::{EpollOp, Interest, PIPE_BUF, PIPE_CAP};
pub use leaving::{Leaving, Next, Templates};
pub use links::TARGET_MAX;
pub use locks::{Held, Holder, LAST, LOCKS_MAX, Range, VOLUME_LOCKS_MAX};
pub use outside::Found;
pub use rhizo::{Kept, Place};
pub use room::Sums;
use store::commit::Stored;
use view::Route;
pub use view::{Lock, Parked, Subtree, Tree, Volume};

/// Inode number (index in the inode table).
pub type Ino = u32;
/// File descriptor number.
pub type Fd = u32;

/// Size of a file block.
pub const BLOCK: usize = 4096;
/// Longest path, the zero byte at its end counted.
pub const PATH_MAX: usize = 4096;
/// Longest file name.
pub const NAME_MAX: usize = 255;
/// Most descriptors a cell may have open.
pub const FD_MAX: usize = 1024;
/// Sockets a cell may hold until the kernel sets its quota
/// (`rhizo_cell::quota::SOCKETS_DEFAULT`, finding S21).
pub const SOCKETS_DEFAULT: usize = 256;
/// Most file data a cell may hold, and the largest file size (bytes). One
/// call frees it whole: raising this makes the longest call longer (design D5
/// of `bound-long-calls`).
pub const DATA_MAX: u64 = 256 << 20;
/// Most files, directories and links a cell may have (the root included):
/// bounds the kernel memory its names take, and so how deep a path can nest.
pub const INODES_MAX: usize = 16_384;
/// Kernel memory a name takes besides its bytes, counted against the
/// cell's memory ([`Tables::charged`]): its directory entry, and the inode
/// it most often is the only name of (an estimate, on the high side).
pub const NAME_COST: u64 = 256;
/// Kernel memory the slot of a block, or of a hole, takes in its file's
/// block list, counted against the cell's memory ([`Tables::charged`]):
/// twice, as a list that grew may have room for as many again.
pub const SLOT_COST: u64 = 16;

/// Bytes a block a cell has not counted yet takes of its memory once it
/// writes to it: the block and its slot.
pub const BLOCK_COST: u64 = BLOCK as u64 + SLOT_COST;
/// Kernel memory that keeping a description's place in a directory takes
/// besides the name, counted against the cell's memory
/// ([`Tables::charged`]): its entry in a list with room to grow.
const PLACE_COST: u64 = 128;
/// The most a description's place in a directory counts.
pub const PLACE_MAX: u64 = PLACE_COST + NAME_MAX as u64;
/// Kernel memory a descriptor watched by an `epoll` instance takes, counted
/// against the cell's memory ([`Tables::charged`]): its entry, and that it was
/// reported (module `edges`), twice, as a list that grew may have room for as
/// many again.
pub const INTEREST_COST: u64 =
    2 * (core::mem::size_of::<io::Interest>() + core::mem::size_of::<edges::Entry>()) as u64;
const ROOT: Ino = 0;

/// A place in a directory being read ([`Fs::dir_place`]): its offset, and
/// the last name given.
#[derive(Debug)]
pub struct DirPlace(u64, Option<Vec<u8>>);

/// Why an operation failed, with its Linux error number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NotFound,
    Exists,
    NotDir,
    IsDir,
    NotEmpty,
    BadFd,
    Invalid,
    NameTooLong,
    TooManyFiles,
    /// The cell holds as many sockets as its quota allows (`ENFILE`).
    TooManySockets,
    /// The crew holds as many open files as the cell's quota allows
    /// (`ENFILE`).
    TooManyOpen,
    Busy,
    /// The cell holds [`DATA_MAX`] bytes of file data, or [`INODES_MAX`]
    /// files and directories.
    NoSpace,
    /// It would copy what other cells share, and was not given the memory
    /// ([`Tables::copies`]): it changed nothing.
    NoMemory,
    /// The cell holds [`LOCKS_MAX`] locks, or locks are not for this file.
    NoLocks,
    /// Past the largest file size.
    TooBig,
    /// It would wait (`EAGAIN`).
    Again,
    /// The read end of a pipe is closed (`EPIPE`).
    Pipe,
    /// Not allowed for this kind of descriptor (`EPERM`).
    Perm,
    /// Not a socket descriptor (`ENOTSOCK`).
    NotSocket,
    /// A file that cannot be opened: a socket (`ENXIO`).
    NoDevice,
    /// The path names no socket (`ECONNREFUSED`).
    Refused,
    /// The kernel keeps it: `/run/rhizo`, or a read-only view (`EROFS`).
    ReadOnly,
    /// The file of the running program, opened to write (`ETXTBSY`).
    TextBusy,
    /// Too many links on a path (`ELOOP`).
    Loop,
    /// Opened through a view since revoked (`EIO`).
    Io,
    /// Across a view's boundary (`EXDEV`).
    CrossDevice,
    /// The call needs a volume's disk first: it changed nothing and is to
    /// be made again (module `store`). No cell sees it.
    Wait,
}

impl Error {
    /// The Linux `errno` value.
    pub const fn errno(self) -> i64 {
        match self {
            Error::Perm => 1,
            Error::NotFound => 2,
            Error::Io => 5,
            Error::NoDevice => 6,
            Error::Again | Error::Wait => 11,
            Error::NoMemory => 12,
            Error::NoLocks => 37,
            Error::Pipe => 32,
            Error::NotSocket => 88,
            Error::Refused => 111,
            Error::BadFd => 9,
            Error::Busy => 16,
            Error::Exists => 17,
            Error::CrossDevice => 18,
            Error::NotDir => 20,
            Error::IsDir => 21,
            Error::Invalid => 22,
            Error::TooManySockets | Error::TooManyOpen => 23,
            Error::TooManyFiles => 24,
            Error::TextBusy => 26,
            Error::TooBig => 27,
            Error::ReadOnly => 30,
            Error::NoSpace => 28,
            Error::NameTooLong => 36,
            Error::NotEmpty => 39,
            Error::Loop => 40,
        }
    }
}

/// Result of a file system operation.
pub type Result<T> = core::result::Result<T, Error>;

type Block = [u8; BLOCK];

/// A block shared between forks, its data apart from the count.
type Shared = Arc<Content>;

/// Whether a file of another cell, or a view of this one, holds `block` of a
/// file too: a write to it copies it, and dropping it frees nothing.
fn held_elsewhere(block: &Shared) -> bool {
    Arc::strong_count(block) > 1
}

/// Lets go of `block`; whether others still hold it. Of those that let go
/// at once on several CPUs, just one frees it, so [`held_elsewhere`] before
/// does not tell.
fn leave(block: Shared) -> bool {
    Arc::into_inner(block).is_none()
}

/// Lets go of the blocks of `record`, if it is a file; how many of them
/// others still hold, of those `account` counts.
fn leave_record(record: Arc<Inode>, account: Account) -> u64 {
    let Node::File(f) = &record.node else {
        return 0;
    };
    let held = f.held(account);
    match Arc::into_inner(record).map(|i| i.node) {
        None => held.blocks,
        Some(Node::File(f)) => (f.blocks.into_iter().flatten())
            .map(|b| u64::from(b.account() == account) & u64::from(leave(b)))
            .sum(),
        Some(_) => 0,
    }
}

/// A block for a change to use, if it was set aside, and the one the change
/// copied, which others held ([`Tables::changed_block`]).
#[derive(Debug, Default)]
struct Changing {
    spare: Option<Shared>,
    old: Option<Shared>,
}

/// `block` to change, a copy of it if others hold it.
#[inline(always)]
fn to_change<'a>(block: &'a mut Shared, changing: &mut Changing) -> &'a mut Block {
    if held_elsewhere(block) {
        let copy = match changing.spare.take() {
            Some(mut spare) => {
                let content = Arc::get_mut(&mut spare).expect("held by nobody else");
                content.copy_from(block);
                spare
            }
            None => Arc::new(Content::clone(block)),
        };
        changing.old = Some(core::mem::replace(block, copy));
    }
    let content: &mut Content = Arc::make_mut(block);
    content
}

/// One page of a regular file as it is now, for mapping it into a cell
/// (`mmap`, the loader): the file's block, held. While it is held, or its
/// [`name`](Page::name), the block cannot change in place (a write to the
/// file gives it another), so [`key`](Page::key) names these bytes and no
/// others.
#[derive(Debug, Clone)]
pub struct Page {
    block: Option<Shared>,
    len: usize,
    public: bool,
}

impl Page {
    /// Identity of the page's contents: two pages alive at once have the
    /// same key only if they hold the same bytes. `None` for a page with no
    /// file data (a hole, or past the end), which reads as zeros.
    pub fn key(&self) -> Option<(usize, usize)> {
        let block = self.block.as_ref()?;
        Some((Arc::as_ptr(block) as usize, self.len))
    }

    /// What keeps the page's [`key`](Page::key) its own without its bytes;
    /// `None` like the key.
    pub fn name(&self) -> Option<PageName> {
        self.block.as_ref().map(|b| PageName {
            _block: Arc::downgrade(b),
        })
    }

    /// The file's bytes in this page (at most [`BLOCK`]); the rest of the
    /// page reads as zero.
    pub fn bytes(&self) -> &[u8] {
        self.block.as_ref().map_or(&[], |b| &b[..self.len])
    }

    /// Whether the page is of a public file (design D21 of
    /// `add-cell-hierarchy`): one of a set the host published, never
    /// written since. Only such a page may be shared between domains.
    pub fn is_public(&self) -> bool {
        self.public
    }
}

/// Holds the [`key`](Page::key) of a page, not its bytes: while it lives, no
/// other bytes get that key, and the block goes when the last file or
/// [`Page`] drops it. The key is the address of the block's count, which a
/// weak reference keeps taken; a write to the block moves its data under a
/// new count (`Arc::make_mut`), so to a new key.
#[derive(Debug)]
pub struct PageName {
    _block: Weak<Content>,
}

/// A regular file held as it was when taken ([`Fs::held_file`]): a write to
/// the file, or its end, changes nothing here.
#[derive(Debug, Clone)]
pub struct HeldFile(Arc<Inode>, Ino);

impl HeldFile {
    fn file(&self) -> &File {
        match &self.0.node {
            Node::File(file) => file,
            _ => unreachable!("only regular files are held"),
        }
    }

    pub fn size(&self) -> u64 {
        self.file().size
    }

    /// Page `index` (of [`BLOCK`] bytes).
    pub fn page(&self, index: u64) -> Page {
        self.file().page(index)
    }
}

/// What others shared of the files of a cell that is gone, held while they do
/// ([`Fs::leave_shared`]).
#[derive(Debug, Default)]
pub struct HeldFiles {
    /// All of it, while others share the tables themselves.
    tables: Option<Arc<Tables>>,
    /// Then the files and directories they share, by number.
    records: Vec<(Ino, Arc<Inode>)>,
    /// And what they have open: pipes, counters, `epoll` instances.
    objects: Vec<(u32, Arc<io::Object>)>,
    /// The same of each volume that was the cell's alone, which its copies
    /// have one of their own of.
    volumes: Vec<HeldFiles>,
}

impl HeldFiles {
    /// What others share of `tables`, let go of by a cell.
    fn of(tables: Tables) -> Self {
        let Tables {
            inodes,
            objects,
            views,
            ..
        } = tables;
        let volumes = views.as_ref().map(|v| v.held()).unwrap_or_default();
        // What it has open there goes: its copies have their own.
        drop(views);
        let held = |(ino, record): (usize, Option<Arc<Inode>>)| {
            let mut record = record?;
            if Arc::strong_count(&record) == 1 {
                let Node::File(f) = &mut Arc::make_mut(&mut record).node else {
                    return None;
                };
                for block in &mut f.blocks {
                    *block = block.take().filter(held_elsewhere);
                }
                f.blocks.iter().flatten().next()?;
            }
            Some((ino as Ino, record))
        };
        let shared = |(i, object): (u32, Option<Arc<io::Object>>)| {
            Some((i, object.filter(|o| Arc::strong_count(o) > 1)?))
        };
        Self {
            tables: None,
            records: inodes.into_iter().enumerate().filter_map(held).collect(),
            objects: (0..).zip(objects).filter_map(shared).collect(),
            volumes,
        }
    }

    /// All of `tables`, which others share.
    fn whole(tables: Arc<Tables>) -> Self {
        Self {
            tables: Some(tables),
            ..Self::default()
        }
    }

    fn record(&self, ino: usize) -> Option<&Arc<Inode>> {
        if let Some(tables) = &self.tables {
            return tables.inodes.get(ino)?.as_ref();
        }
        let at = self.records.binary_search_by_key(&ino, |r| r.0 as usize);
        at.ok().map(|at| &self.records[at].1)
    }

    fn object(&self, i: usize) -> Option<&Arc<io::Object>> {
        if let Some(tables) = &self.tables {
            return tables.objects.get(i)?.as_ref();
        }
        let at = self.objects.binary_search_by_key(&i, |o| o.0 as usize);
        at.ok().map(|at| &self.objects[at].1)
    }

    /// Whether others still share something of them. It lets go of what it
    /// finds nobody does and goes on there the next time: what nobody shares
    /// is not shared again, so all its looks together are one at each block.
    pub fn are_shared(&mut self) -> bool {
        match self.tables.take().map(Arc::try_unwrap) {
            None => {}
            Some(Ok(tables)) => *self = Self::of(tables),
            Some(Err(shared)) => {
                self.tables = Some(shared);
                return true;
            }
        }
        self.volumes.retain_mut(Self::are_shared);
        while (self.objects.last()).is_some_and(|(_, o)| Arc::strong_count(o) == 1) {
            self.objects.pop();
        }
        while let Some((_, last)) = self.records.last_mut() {
            if Arc::strong_count(last) > 1 {
                return true;
            }
            if let Node::File(f) = &mut Arc::make_mut(last).node {
                while let Some(block) = f.blocks.last() {
                    if block.as_ref().is_some_and(held_elsewhere) {
                        return true;
                    }
                    f.blocks.pop();
                }
            }
            self.records.pop();
        }
        !self.objects.is_empty() || !self.volumes.is_empty()
    }
}

/// Contents of a regular file: blocks never written are holes (zeros).
#[derive(Debug, Clone, Default)]
struct File {
    size: u64,
    blocks: Vec<Option<Shared>>,
    /// Who counts all its blocks; [`Account::NONE`] if they are to be asked.
    by: Account,
    /// Published by the host ([`Fs::publish`]) and not written since: its
    /// pages may be shared with other domains (design D21 of
    /// `add-cell-hierarchy`). Any write or truncation clears it, and no
    /// encoding holds it, so a file from bytes is never public.
    public: bool,
}

impl File {
    /// Page `index` ([`Fs::page`]).
    fn page(&self, index: u64) -> Page {
        let at = index.saturating_mul(BLOCK as u64);
        let len = self.size.saturating_sub(at).min(BLOCK as u64) as usize;
        let block = usize::try_from(index)
            .ok()
            .and_then(|i| index::get(&self.blocks, i))
            .and_then(Clone::clone)
            .filter(|_| len > 0);
        Page {
            block,
            len,
            public: self.public,
        }
    }

    /// [`Tables::read_with`] of this file.
    #[inline]
    fn read_with(&self, at: u64, len: usize, drain: impl FnOnce(&[u8]) -> bool) -> Option<usize> {
        const HOLE: Block = [0; BLOCK];
        let (b, off) = (at as usize / BLOCK, at as usize % BLOCK);
        let n = self
            .size
            .saturating_sub(at)
            .min((BLOCK - off).min(len) as u64) as usize;
        if n == 0 {
            return Some(0);
        }
        let block = match index::get(&self.blocks, b) {
            Some(Some(block)) => &block[..],
            _ => &HOLE[..],
        };
        drain(&block[off..off + n]).then_some(n)
    }

    /// Its blocks and holes, for tables of `account`.
    fn held(&self, account: Account) -> Sum {
        let all = self.blocks.iter().filter(|b| b.is_some()).count() as u64;
        let ours = |b: &&Shared| b.account() == account;
        let blocks = match self.by {
            by if by == account => all,
            Account::NONE => self.blocks.iter().flatten().filter(ours).count() as u64,
            _ => 0,
        };
        Sum {
            blocks,
            apart: all - blocks,
            holes: self.blocks.len() as u64 - all,
        }
    }

    /// `account` counts one more of its blocks.
    fn count_by(&mut self, account: Account) {
        if self.by != account {
            self.by = match self.blocks.len() {
                1 => account,
                _ => Account::NONE,
            };
        }
    }

    /// [`held`](Self::held) of every file among `inodes`.
    fn held_among<'a>(inodes: impl IntoIterator<Item = &'a Arc<Inode>>, account: Account) -> Sum {
        let mut sum = Sum::default();
        for i in inodes {
            if let Node::File(f) = &i.node {
                sum += f.held(account);
            }
        }
        sum
    }

    /// Cuts the block list to at most `len` slots, ending at a block, and
    /// gives back the memory of the rest; returns what went, and how many of
    /// the blocks `account` counts other files hold, of those that do not go
    /// to `aside`.
    fn cut(&mut self, len: usize, account: Account, aside: &mut Option<Box<Aside>>) -> (Sum, u64) {
        let (mut sum, mut kept) = (Sum::default(), 0);
        while let Some(last) = self.blocks.last() {
            if last.is_some() && self.blocks.len() <= len {
                break;
            }
            match self.blocks.pop().flatten() {
                Some(b) if b.account() == account => {
                    sum.blocks += 1;
                    kept += u64::from(Aside::block(aside, b, true));
                }
                Some(b) => {
                    sum.apart += 1;
                    Aside::block(aside, b, false);
                }
                None => sum.holes += 1,
            }
        }
        if self.blocks.capacity() > 2 * self.blocks.len() + 8 {
            self.blocks.shrink_to_fit();
        }
        (sum, kept)
    }
}

/// A directory's names, which copies of it share.
type Entries = BTreeMap<Arc<[u8]>, Ino>;

#[derive(Debug, Clone)]
enum Node {
    Dir {
        entries: Entries,
        parent: Ino,
    },
    File(File),
    /// A regular file of a volume on disk (module `store`).
    Stored(Stored),
    /// A Unix socket's name: the number the kernel's sockets know it by
    /// (0: no socket any more).
    Socket(u64),
    /// A symbolic link to this path (module `links`).
    Link(Arc<[u8]>),
    /// An entry of `/run/rhizo`, kept by the kernel (module `rhizo`).
    Kept(Kept),
    /// A file of `/dev`, in no table (module `dev`).
    Device(Device),
}

#[derive(Debug, Clone)]
struct Inode {
    /// Directory entries naming it (1 for a directory while it exists).
    links: u32,
    node: Node,
}

/// What a descriptor or a name refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The cell's console (standard input, output, error).
    Console,
    /// A regular file.
    File,
    /// A directory (opened for `getdents64`).
    Dir,
    /// A pipe end.
    Pipe,
    /// An event counter (`eventfd`).
    Event,
    /// An `epoll` instance.
    Epoll,
    /// Anything opened with `O_PATH`, a cell handle's entry among them: no
    /// input or output goes through it.
    Handle,
    /// A socket, or a Unix socket's name.
    Socket,
    /// A symbolic link.
    Link,
    /// A file of `/dev`.
    Device(Device),
}

/// What an open file description refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Console,
    Inode(Ino),
    /// Object index; `true` for the write end.
    Pipe(u32, bool),
    Event(u32),
    Epoll(u32),
    /// A socket handle of the kernel (`rhizo-net`), opaque here.
    Socket(u32),
    /// A file or directory of a live view (an index of the cell's
    /// [`view::Views`]).
    View(u32),
    /// Opened through a view since revoked: everything fails with `EIO`.
    Revoked,
    /// A cell handle's entry opened with `O_PATH` (object index).
    Handle(u32),
}

/// An open file description, shared by duplicated descriptors.
#[derive(Debug, Clone)]
struct Desc {
    target: Target,
    /// Of a directory, the entries read (`.` and `..` included).
    offset: u64,
    flags: u32,
    refs: u32,
}

/// How to open a file (the architecture-independent part of `open` flags).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenFlags {
    pub read: bool,
    pub write: bool,
    pub create: bool,
    pub exclusive: bool,
    pub truncate: bool,
    pub append: bool,
    pub directory: bool,
    /// The link itself, if the last name is one: fails (`Loop`), or opens it
    /// with [`O_PATH_FLAG`].
    pub nofollow: bool,
}

/// `fstat` data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub ino: u64,
    pub kind: Kind,
    pub links: u32,
    pub size: u64,
}

/// One `getdents64` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub ino: u64,
    pub kind: Kind,
    pub name: Vec<u8>,
    /// The offset after it, to go on from there.
    pub next: u64,
}

/// Origin of `lseek`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whence {
    Set,
    Current,
    End,
}

/// File status flags kept for `fcntl(F_GETFL)` (append is applied).
pub const O_APPEND_FLAG: u32 = 0x400;
/// `O_NONBLOCK` (the same value on both architectures).
pub const O_NONBLOCK_FLAG: u32 = 0x800;
/// `O_PATH`, the same on both architectures.
pub const O_PATH_FLAG: u32 = 0o10_000_000;

/// What a volume's tables keep of what is open, so that no call walks what
/// all its cells have open: free slots, the last freed taken first, with
/// room for all of them (closing allocates nothing), and how many
/// descriptions are open on each inode number.
#[derive(Debug, Clone, Default)]
struct Opened {
    free_fds: Vec<Fd>,
    free_descs: Vec<u32>,
    on: Vec<u32>,
    /// On disk, the file locks there; a view in memory has them in its
    /// [`Tree`].
    locks: locks::Locks,
}

/// A slot of `free`, or the one after the last of `len`.
fn free_slot(free: &mut Vec<u32>, len: usize) -> usize {
    free.pop().map_or_else(
        || {
            free.reserve(len + 1);
            len
        },
        |slot| slot as usize,
    )
}

/// Set in the flags of a description no descriptor names: a process of the
/// crew works in that directory or runs that program ([`Process`]). Above
/// every `open` flag; in no snapshot.
const PLACE: u32 = 1 << 30;

/// What of a cell's [`Tables`] is each process's own; the processes of a crew
/// share the rest (design D5 of `add-cell-processes`).
#[derive(Debug, Clone)]
struct Own {
    /// Descriptor → description index, and the close-on-exec flag.
    fds: Vec<Option<(u32, bool)>>,
    /// Descriptors the cell may have open (its quota, at most [`FD_MAX`]).
    fd_limit: u32,
    cwd: Ino,
    /// The working directory when it is in a live view (an index of the
    /// views' `open`); `cwd` is then the view's mount point.
    view_cwd: Option<u32>,
    /// The file the cell was started from, held as if open (module
    /// `program`).
    program: Option<Ino>,
    /// The process's number in its crew, the first one's 1; 0 in a cell that
    /// never had another process.
    crew: u32,
    /// Whether the crew has other processes now.
    others: bool,
    /// Bytes an operation may copy of what other cells share: any amount
    /// until [`Fs::own`], then only what [`grant`](Tables::grant) gives.
    room: u64,
    /// What the last operation that failed with [`Error::NoMemory`] needs.
    copies: Copies,
    /// The parts of it other cells hold, and the bytes of each.
    sharing: Vec<(copies::Held, u64)>,
    /// Socket handles whose last description closed, for the kernel to
    /// release ([`Tables::take_released`]); empty between system calls.
    released: Vec<u32>,
    /// Grants of `/run/rhizo` entries the cell unlinked, with their labels,
    /// for the kernel to drop ([`Tables::take_dropped`]); empty between
    /// system calls.
    dropped: Vec<(u32, Vec<u8>)>,
    /// In a process of a crew, what its lock is not held for.
    aside: Option<Box<Aside>>,
}

/// The tables of a file system: inodes, open descriptions, descriptors,
/// other open objects and the working directory. Reached through an [`Fs`].
#[derive(Debug, Clone)]
pub struct Tables {
    own: Own,
    inodes: Vec<Option<Arc<Inode>>>,
    /// No slot of `inodes` before this one is free, so that a new file does
    /// not look at every other.
    full: usize,
    descs: Vec<Option<Desc>>,
    /// File blocks held (shared ones included), at most `DATA_MAX / BLOCK`.
    used: u64,
    /// Holes in the files' block lists, [`SLOT_COST`] each.
    holes: u64,
    /// Who counts the blocks the cell writes (module `counted`).
    account: Account,
    /// Blocks held besides that another account counts, or none.
    apart: u64,
    /// Holes held besides that the cell does not count: it got them so.
    gaps: u64,
    /// File blocks dropped so far that other files held ([`Tables::kept`]).
    kept: u64,
    /// File blocks copied so far that others held on to ([`Tables::copied`]).
    copied: u64,
    /// Bytes the directory entries take: [`NAME_COST`] and the name each.
    names: u64,
    /// Bytes the targets of its links take: 0 without links.
    targets: u64,
    /// Whether the cell shares, or shared, a directory of its own.
    shares: bool,
    /// Open socket descriptions.
    socket_descs: u32,
    /// Pipes, each counted at its capacity against the cell's memory.
    pipes: u32,
    /// Entries of the `epoll` interest lists, [`INTEREST_COST`] each.
    interests: u64,
    /// Pipes, event counters and `epoll` instances.
    objects: Vec<Option<Arc<io::Object>>>,
    /// Sockets (open socket descriptions) the cell may hold.
    socket_limit: usize,
    /// The pipe whose write end the host holds, outside the descriptors:
    /// standard input from the host ([`Tables::host_input`]).
    input: Option<u32>,
    /// The directory `/run/rhizo`, once the kernel made it
    /// ([`Tables::rhizo_dir`]).
    rhizo: Option<Ino>,
    /// `/run/rhizo` entries holding a socket ([`Kept::Socket`]).
    kept_sockets: u32,
    /// In a volume's tables, which hold what every cell has open there,
    /// suspended copies too, what is to be known of `fds` and `descs`
    /// without a search (issues #621, #650); no program sees their numbers.
    /// `None` in a cell's, whose descriptors are the lowest free ones.
    opened: Option<Box<Opened>>,
    /// Views mounted in the tree, once there is one (module `view`).
    views: Option<Box<view::Views>>,

    /// Of each description in the middle of a directory, the last name it
    /// gave: reading goes on after it, whatever was made or removed since.
    /// None once its offset is moved. Most cells have none.
    places: Vec<(u32, Box<[u8]>)>,
    /// Bytes they take: [`PLACE_COST`] and the name each.
    place_bytes: u64,
    /// Ranges of its files locked (module `locks`).
    locks: Vec<locks::Lock>,
    /// Counts changes to pipes, event counters and `epoll` instances
    /// ([`Tables::changes`]).
    changes: u64,
    /// Bytes of [`names`](Self::names) inherited from the cell this one is a
    /// copy of and not counted against its memory yet (module `copies`).
    owed: u64,
    /// Bytes of these tables the cell counted against its memory when it
    /// [made them its own](Fs::own).
    own_bytes: u64,
    /// What of these the cell got from a template and did not change.
    inherited: Option<Box<copies::Inherited>>,
}

impl Tables {
    /// An empty tree (`/`) with descriptors 0–2 on the console.
    fn new() -> Self {
        let root = Inode {
            links: 1,
            node: Node::Dir {
                entries: BTreeMap::new(),
                parent: ROOT,
            },
        };
        let console = Desc {
            target: Target::Console,
            offset: 0,
            flags: 2, // O_RDWR
            refs: 3,
        };
        Self {
            own: Own {
                fds: vec![Some((0, false)); 3],
                fd_limit: FD_MAX as u32,
                cwd: ROOT,
                view_cwd: None,
                program: None,
                crew: 0,
                others: false,
                room: u64::MAX,
                copies: Copies::NONE,
                sharing: Vec::new(),
                released: Vec::new(),
                dropped: Vec::new(),
                aside: None,
            },
            inodes: vec![Some(Arc::new(root))],
            full: 0,
            descs: vec![Some(console)],
            used: 0,
            holes: 0,
            account: Account::new(),
            apart: 0,
            gaps: 0,
            kept: 0,
            copied: 0,
            places: Vec::new(),
            place_bytes: 0,
            locks: Vec::new(),
            names: 0,
            targets: 0,
            shares: false,
            socket_descs: 0,
            pipes: 0,
            interests: 0,
            objects: Vec::new(),
            socket_limit: SOCKETS_DEFAULT,
            input: None,
            rhizo: None,
            kept_sockets: 0,
            opened: None,
            views: None,

            changes: 0,
            owed: 0,
            own_bytes: 0,
            inherited: None,
        }
    }
}

fn kind_of(inode: &Inode) -> Kind {
    match inode.node {
        Node::Dir { .. } => Kind::Dir,
        Node::File(_) | Node::Stored(_) => Kind::File,
        Node::Socket(_) => Kind::Socket,
        Node::Link(_) => Kind::Link,
        Node::Kept(k) => k.kind(),
        Node::Device(d) => Kind::Device(d),
    }
}

#[cfg(test)]
mod copies_tests;
#[cfg(test)]
mod counted_tests;
#[cfg(test)]
mod crew_tests;
#[cfg(test)]
mod dev_tests;
#[cfg(test)]
mod io_tests;
#[cfg(test)]
mod leaving_tests;
#[cfg(test)]
mod links_tests;
#[cfg(test)]
mod locks_tests;
#[cfg(test)]
mod locks_volume_tests;
#[cfg(test)]
mod outside_tests;
#[cfg(test)]
mod rhizo_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod view_tests;
