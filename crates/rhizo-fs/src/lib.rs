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

mod codec;
mod copies;
mod dev;
mod io;
mod locks;
mod program;
mod rhizo;
pub mod store;
mod view;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Bound;
use rhizo_hal::index;

pub use codec::Base;
pub use codec::DecodeError;
pub use copies::{Copies, Fs};
pub use dev::Device;
pub use io::{EpollOp, Interest, PIPE_BUF, PIPE_CAP};
pub use locks::{Held, Holder, LAST, LOCKS_MAX, Range, VOLUME_LOCKS_MAX};
pub use rhizo::{Kept, Place};
use store::commit::Stored;
use view::Route;
pub use view::{Lock, Parked, Subtree, Tree, Volume};

/// Inode number (index in the inode table).
pub type Ino = u32;
/// File descriptor number.
pub type Fd = u32;

/// Size of a file block.
pub const BLOCK: usize = 4096;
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
/// Most files and directories a cell may have (the root included): bounds
/// the kernel memory its names take, and so how deep a path can nest.
pub const INODES_MAX: usize = 4096;
/// Kernel memory a name takes besides its bytes, counted against the
/// cell's memory ([`Tables::charged`]): its directory entry, and the inode
/// it most often is the only name of (an estimate, on the high side).
pub const NAME_COST: u64 = 256;
/// Kernel memory the slot of a block, or of a hole, takes in its file's
/// block list, counted against the cell's memory ([`Tables::charged`]):
/// twice, as a list that grew may have room for as many again.
pub const SLOT_COST: u64 = 16;
/// Kernel memory that keeping a description's place in a directory takes
/// besides the name, counted against the cell's memory
/// ([`Tables::charged`]): its entry in a list with room to grow.
const PLACE_COST: u64 = 128;
/// The most a description's place in a directory counts.
pub const PLACE_MAX: u64 = PLACE_COST + NAME_MAX as u64;
/// Kernel memory a descriptor watched by an `epoll` instance takes, counted
/// against the cell's memory ([`Tables::charged`]): its entry, twice, as a
/// list that grew may have room for as many again.
pub const INTEREST_COST: u64 = 2 * core::mem::size_of::<io::Interest>() as u64;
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
            Error::TooManySockets => 23,
            Error::TooManyFiles => 24,
            Error::TextBusy => 26,
            Error::TooBig => 27,
            Error::ReadOnly => 30,
            Error::NoSpace => 28,
            Error::NameTooLong => 36,
            Error::NotEmpty => 39,
        }
    }
}

/// Result of a file system operation.
pub type Result<T> = core::result::Result<T, Error>;

type Block = [u8; BLOCK];

/// A block shared between forks. The count lives apart from the data
/// (`Arc<Box<_>>`, not `Arc<Block>`), so the data fills exactly one page of
/// the kernel heap instead of spilling 16 bytes into a second one.
type Shared = Arc<Box<Block>>;

/// Whether a file of another cell, or a view of this one, holds `block` of a
/// file too: a write to it copies it, and dropping it frees nothing.
fn held_elsewhere(block: &Shared) -> bool {
    Arc::strong_count(block) > 1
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
    _block: Weak<Box<Block>>,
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

/// Contents of a regular file: blocks never written are holes (zeros).
#[derive(Debug, Clone, Default)]
struct File {
    size: u64,
    blocks: Vec<Option<Shared>>,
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

    /// Blocks written, and holes: the slots of the block list without one.
    fn held(&self) -> (u64, u64) {
        let held = self.blocks.iter().filter(|b| b.is_some()).count();
        (held as u64, (self.blocks.len() - held) as u64)
    }

    /// [`held`](Self::held) of every file among `inodes`.
    fn held_among<'a>(inodes: impl IntoIterator<Item = &'a Arc<Inode>>) -> (u64, u64) {
        let (mut blocks, mut holes) = (0, 0);
        for i in inodes {
            if let Node::File(f) = &i.node {
                let (held, gaps) = f.held();
                blocks += held;
                holes += gaps;
            }
        }
        (blocks, holes)
    }

    /// Cuts the block list to at most `len` slots, ending at a block, and
    /// gives back the memory of the rest; returns how many blocks and holes
    /// went, and how many of those blocks other files hold.
    fn cut(&mut self, len: usize) -> (u64, u64, u64) {
        let (mut blocks, mut holes, mut kept) = (0, 0, 0);
        while let Some(last) = self.blocks.last() {
            match last {
                Some(_) if self.blocks.len() <= len => break,
                Some(b) => {
                    blocks += 1;
                    kept += u64::from(held_elsewhere(b));
                }
                None => holes += 1,
            }
            self.blocks.pop();
        }
        if self.blocks.capacity() > 2 * self.blocks.len() + 8 {
            self.blocks.shrink_to_fit();
        }
        (blocks, holes, kept)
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

/// The tables of a file system: inodes, open descriptions, descriptors,
/// other open objects and the working directory. Reached through an [`Fs`].
#[derive(Debug, Clone)]
pub struct Tables {
    inodes: Vec<Option<Arc<Inode>>>,
    descs: Vec<Option<Desc>>,
    /// Descriptor → description index, and the close-on-exec flag.
    fds: Vec<Option<(u32, bool)>>,
    cwd: Ino,
    /// File blocks held (shared ones included), at most `DATA_MAX / BLOCK`.
    used: u64,
    /// Holes in the files' block lists, [`SLOT_COST`] each.
    holes: u64,
    /// File blocks dropped so far that other files held ([`Tables::kept`]).
    kept: u64,
    /// Bytes the directory entries take: [`NAME_COST`] and the name each.
    names: u64,
    /// Open socket descriptions.
    socket_descs: u32,
    /// Pipes, each counted at its capacity against the cell's memory.
    pipes: u32,
    /// Entries of the `epoll` interest lists, [`INTEREST_COST`] each.
    interests: u64,
    /// Pipes, event counters and `epoll` instances.
    objects: Vec<Option<Arc<io::Object>>>,
    /// Socket handles whose last description closed, for the kernel to
    /// release ([`Tables::take_released`]); empty between system calls.
    released: Vec<u32>,
    /// Descriptors the cell may have open (its quota, at most [`FD_MAX`]).
    fd_limit: usize,
    /// Sockets (open socket descriptions) the cell may hold.
    socket_limit: usize,
    /// The pipe whose write end the host holds, outside the descriptors:
    /// standard input from the host ([`Tables::host_input`]).
    input: Option<u32>,
    /// The directory `/run/rhizo`, once the kernel made it
    /// ([`Tables::rhizo_dir`]).
    rhizo: Option<Ino>,
    /// Grants of `/run/rhizo` entries the cell unlinked, with their labels,
    /// for the kernel to drop ([`Tables::take_dropped`]); empty between
    /// system calls.
    dropped: Vec<(u32, Vec<u8>)>,
    /// `/run/rhizo` entries holding a socket ([`Kept::Socket`]).
    kept_sockets: u32,
    /// The file the cell was started from, held as if open (module
    /// `program`).
    program: Option<Ino>,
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
    /// Bytes an operation may copy of what other cells share: any amount
    /// until [`Fs::own`], then only what [`grant`](Self::grant) gives.
    room: u64,
    /// What the last operation that failed with [`Error::NoMemory`] needs.
    copies: Copies,
    /// The parts of it other cells hold, and the bytes of each.
    sharing: Vec<(copies::Held, u64)>,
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
            inodes: vec![Some(Arc::new(root))],
            descs: vec![Some(console)],
            fds: vec![Some((0, false)); 3],
            cwd: ROOT,
            used: 0,
            holes: 0,
            kept: 0,
            places: Vec::new(),
            place_bytes: 0,
            locks: Vec::new(),
            names: 0,
            socket_descs: 0,
            pipes: 0,
            interests: 0,
            objects: Vec::new(),
            released: Vec::new(),
            fd_limit: FD_MAX,
            socket_limit: SOCKETS_DEFAULT,
            input: None,
            rhizo: None,
            dropped: Vec::new(),
            kept_sockets: 0,
            program: None,
            opened: None,
            views: None,

            changes: 0,
            owed: 0,
            own_bytes: 0,
            room: u64::MAX,
            copies: Copies::default(),
            sharing: Vec::new(),
        }
    }

    /// Sets the cell's quotas on descriptors (`EMFILE` past it, capped at
    /// [`FD_MAX`]) and sockets (`ENFILE` past it). Descriptors already open
    /// stay open. Not encoded: the kernel sets them from the cell's quota.
    pub fn set_limits(&mut self, files: usize, sockets: usize) {
        self.fd_limit = files.min(FD_MAX);
        self.socket_limit = sockets;
    }

    /// The limits [`set_limits`](Self::set_limits) set: descriptors and
    /// sockets ([`FD_MAX`] and [`SOCKETS_DEFAULT`] until set).
    pub fn limits(&self) -> (usize, usize) {
        (self.fd_limit, self.socket_limit)
    }

    fn inode(&self, ino: Ino) -> &Inode {
        match self.inodes.get(ino as usize) {
            Some(slot) => slot.as_deref(),
            None => dev::inode(ino),
        }
        .expect("inode numbers in use are valid")
    }

    fn inode_mut(&mut self, ino: Ino) -> &mut Inode {
        Arc::make_mut(
            self.inodes[ino as usize]
                .as_mut()
                .expect("inode numbers in use are valid"),
        )
    }

    fn alloc_inode(&mut self, inode: Inode) -> Result<Ino> {
        let inode = Some(Arc::new(inode));
        if let Some(disk) = self.disk_mut() {
            let ino = disk.new_number().ok_or(Error::NoSpace)?;
            if self.inodes.len() <= ino as usize {
                self.inodes.push(None);
            }
            self.inodes[ino as usize] = inode;
            return Ok(ino);
        }
        match self.inodes.iter().position(Option::is_none) {
            Some(i) => {
                self.inodes[i] = inode;
                Ok(i as Ino)
            }
            None if self.inodes.len() >= INODES_MAX => Err(Error::NoSpace),
            None => {
                self.inodes.push(inode);
                Ok((self.inodes.len() - 1) as Ino)
            }
        }
    }

    /// Frees `ino` if no name and no open description refers to it.
    fn maybe_free(&mut self, ino: Ino) {
        if self.inode(ino).links == 0 && !self.is_open(ino) {
            self.free_inode(ino);
        }
    }

    /// Whether a description is open on inode `ino`, or it is the program's
    /// file, held as if one were.
    fn is_open(&self, ino: Ino) -> bool {
        self.program == Some(ino) || self.has_open(ino)
    }

    /// Whether a description is open on inode `ino`.
    fn has_open(&self, ino: Ino) -> bool {
        match &self.opened {
            Some(opened) => opened.on.get(ino as usize).is_some_and(|&n| n > 0),
            None => (self.descs.iter().flatten()).any(|d| d.target == Target::Inode(ino)),
        }
    }

    /// Frees inode `ino`, which nothing names or has open.
    fn free_inode(&mut self, ino: Ino) {
        self.drop_blocks(ino);
        if self.disk().is_some() {
            self.free_stored(ino);
        }
        self.inodes[ino as usize] = None;
    }

    /// Counts the blocks of `ino`, whose record goes, as no longer held.
    fn drop_blocks(&mut self, ino: Ino) {
        let record = self.record(ino);
        if let Node::File(f) = &record.node {
            let (held, holes) = f.held();
            let kept = match Arc::strong_count(record) {
                1 => (f.blocks.iter().flatten())
                    .filter(|b| held_elsewhere(b))
                    .count() as u64,
                _ => held,
            };
            self.used -= held;
            self.holes -= holes;
            self.kept += kept;
        }
    }

    /// Whether the record of inode `ino` stays once its name is gone: it is
    /// open, or a volume's disk has it.
    fn stays(&self, ino: Ino) -> bool {
        self.is_open(ino) || self.disk().is_some()
    }

    /// Inode `ino` lost its name; `stays` as [`stays`](Self::stays) said.
    /// A record that goes is not changed first, which would copy one other
    /// cells share.
    fn unnamed(&mut self, ino: Ino, stays: bool) {
        if !stays {
            return self.free_inode(ino);
        }
        let inode = self.inode_mut(ino);
        inode.links -= 1;
        if let Node::Dir { parent, .. } = &mut inode.node {
            // A removed directory still open lists nothing; `..` is itself.
            *parent = ino;
        }
        self.maybe_free(ino);
    }

    /// Names `ino` `name` in directory `dir`.
    fn link(&mut self, dir: Ino, name: &[u8], ino: Ino) {
        if let Node::Dir { entries, .. } = &mut self.inode_mut(dir).node {
            entries.insert(name.into(), ino);
            self.names += NAME_COST + name.len() as u64;
            if let Some(disk) = self.disk_mut() {
                disk.renamed(dir, name, None, Some(ino));
            }
        }
    }

    /// Removes the name `name` from directory `dir`.
    fn unlink_name(&mut self, dir: Ino, name: &[u8]) {
        if let Node::Dir { entries, .. } = &mut self.inode_mut(dir).node
            && let Some(ino) = entries.remove(name)
        {
            self.names -= NAME_COST + name.len() as u64;
            if let Some(disk) = self.disk_mut() {
                disk.renamed(dir, name, Some(ino), None);
            }
        }
    }

    /// The last name description `d` gave of its directory, if it is in the
    /// middle of one.
    fn place(&self, d: u32) -> Option<&[u8]> {
        let place = self.places.iter().find(|p| p.0 == d)?;
        Some(&place.1)
    }

    /// Keeps `name` as the place of description `d`, or none.
    fn set_place(&mut self, d: u32, name: Option<Vec<u8>>) {
        if let Some(at) = self.places.iter().position(|p| p.0 == d) {
            let (_, old) = self.places.swap_remove(at);
            self.place_bytes -= PLACE_COST + old.len() as u64;
        }
        if let Some(name) = name {
            self.place_bytes += PLACE_COST + name.len() as u64;
            self.places.push((d, name.into_boxed_slice()));
        }
        if self.places.capacity() > 4 * self.places.len() {
            self.places.shrink_to(2 * self.places.len());
        }
    }

    /// Frees description `d`.
    fn free_desc(&mut self, d: u32) {
        if !self.places.is_empty() {
            self.set_place(d, None);
        }
        let target = self.descs[d as usize].take().map(|d| d.target);
        if let Some(opened) = &mut self.opened {
            opened.free_descs.push(d);
            if let Some(Target::Inode(ino)) = target {
                opened.on[ino as usize] -= 1;
            }
        }
        match target {
            Some(Target::Socket(_)) => self.socket_descs -= 1,
            Some(Target::View(slot)) => self.drop_view_slot(slot),
            _ => {}
        }
    }

    /// Kernel memory these tables hold for the cell, counted against its
    /// memory (design D4 of `add-cell-hierarchy`): its file blocks, shared
    /// ones included, their files' block lists, its names, its `epoll`
    /// interests, and its places in the directories it reads. A fork starts
    /// with its parent's. The volumes of its live views it owns count too
    /// (design D11), and views of others' files do not.
    pub fn charged(&self) -> u64 {
        let own = self.charged_apart();
        match self.views {
            None => own,
            Some(_) => own + self.owned_volumes(Tables::charged) + self.volume_locks_charged(),
        }
    }

    /// [`charged`](Self::charged) without its volumes', which takes no lock.
    pub fn charged_apart(&self) -> u64 {
        self.used * BLOCK as u64
            + (self.used + self.holes) * SLOT_COST
            + self.names
            + self.interests * INTEREST_COST
            + self.place_bytes
            + self.locks_charged()
    }

    /// Descriptors open.
    pub fn descriptor_count(&self) -> usize {
        self.fds.iter().flatten().count()
    }

    /// Bytes of file data these tables dropped so far whose memory nobody
    /// got back: other files, a fork's or a view's, held it (change
    /// `finite-default-limits`), and its own volumes'. Only grows.
    pub fn kept(&self) -> u64 {
        let own = self.kept * BLOCK as u64;
        match self.views {
            None => own,
            Some(_) => own + self.owned_volumes(Tables::kept),
        }
    }

    /// Open socket descriptions: each holds a socket of the kernel, which
    /// the kernel counts against the cell's memory.
    pub fn socket_count(&self) -> u32 {
        self.socket_descs
    }

    /// Pipes: each holds up to [`PIPE_CAP`] bytes of the kernel's memory,
    /// which the kernel counts against the cell's memory (design D2 of
    /// `meter-unmetered-memory`).
    pub fn pipe_count(&self) -> u32 {
        self.pipes
    }

    /// The number of `fd`'s description.
    fn description(&self, fd: Fd) -> Result<u32> {
        let slot = index::get(&self.fds, fd as usize).copied().flatten();
        Ok(slot.ok_or(Error::BadFd)?.0)
    }

    fn desc(&self, fd: Fd) -> Result<&Desc> {
        let d = self.description(fd)?;
        Ok(self.descs[d as usize]
            .as_ref()
            .expect("descriptions in use"))
    }

    fn desc_mut(&mut self, fd: Fd) -> Result<&mut Desc> {
        let d = self.description(fd)?;
        Ok(self.descs[d as usize]
            .as_mut()
            .expect("descriptions in use"))
    }

    /// What descriptor `fd` refers to.
    pub fn kind(&self, fd: Fd) -> Result<Kind> {
        let desc = self.desc(fd)?;
        if desc.flags & O_PATH_FLAG != 0 {
            return Ok(Kind::Handle);
        }
        Ok(match desc.target {
            Target::Console => Kind::Console,
            Target::Inode(ino) => kind_of(self.inode(ino)),
            Target::Pipe(..) => Kind::Pipe,
            Target::Event(_) => Kind::Event,
            Target::Epoll(_) => Kind::Epoll,
            Target::Handle(_) => Kind::Handle,
            Target::Socket(_) => Kind::Socket,
            Target::View(_) | Target::Revoked => {
                let file = self.through(fd)?.ok_or(Error::Io)?;
                return file.read(|t, fd| t.kind(fd));
            }
        })
    }

    /// The directory a relative path starts from: `dirfd` or the working
    /// directory (`None`, `AT_FDCWD`).
    fn base(&self, dirfd: Option<Fd>, path: &[u8]) -> Result<Ino> {
        if path.first() == Some(&b'/') {
            return Ok(ROOT);
        }
        match dirfd {
            None => Ok(self.cwd),
            Some(fd) => match self.desc(fd)?.target {
                Target::Inode(ino) if matches!(self.inode(ino).node, Node::Dir { .. }) => Ok(ino),
                _ => Err(Error::NotDir),
            },
        }
    }

    /// Resolves `path` to its parent directory and last name (`None` for
    /// paths that name a directory itself, like `/`, `.` or `a/..`). A
    /// removed directory still open holds no name and takes none.
    fn parent_of<'p>(&self, dirfd: Option<Fd>, path: &'p [u8]) -> Result<(Ino, Option<&'p [u8]>)> {
        if path.is_empty() {
            return Err(Error::NotFound);
        }
        let mut dir = self.base(dirfd, path)?;
        let parts: Vec<&[u8]> = path
            .split(|&b| b == b'/')
            .filter(|p| !p.is_empty())
            .collect();
        let Some((last, walk)) = parts.split_last() else {
            return Ok((dir, None));
        };
        for part in walk {
            dir = self.step(dir, part)?;
        }
        match *last {
            b"." => Ok((dir, None)),
            b".." => Ok((self.step(dir, b"..")?, None)),
            name if name.len() > NAME_MAX => Err(Error::NameTooLong),
            _ if self.inode(dir).links == 0 => Err(Error::NotFound),
            name => Ok((dir, Some(name))),
        }
    }

    /// One component from directory `dir`.
    fn step(&self, dir: Ino, part: &[u8]) -> Result<Ino> {
        let Node::Dir { entries, parent } = &self.inode(dir).node else {
            return Err(Error::NotDir);
        };
        match part {
            b"." => Ok(dir),
            b".." if self.views.is_some() && self.mount_root(dir) => Ok(dir),
            b".." => Ok(*parent),
            name => self.named(dir, entries, name).ok_or(Error::NotFound),
        }
        .and_then(|ino| match self.inode(ino).node {
            Node::Dir { .. } => Ok(ino),
            _ => Err(Error::NotDir),
        })
    }

    /// The inode `path` names, if any.
    fn lookup(&self, dirfd: Option<Fd>, path: &[u8]) -> Result<Ino> {
        let trailing_slash = path.ends_with(b"/");
        let (dir, name) = self.parent_of(dirfd, path)?;
        let Some(name) = name else {
            return Ok(dir);
        };
        let Node::Dir { entries, .. } = &self.inode(dir).node else {
            return Err(Error::NotDir);
        };
        let ino = self.named(dir, entries, name).ok_or(Error::NotFound)?;
        if trailing_slash && !matches!(self.inode(ino).node, Node::Dir { .. }) {
            return Err(Error::NotDir);
        }
        Ok(ino)
    }

    fn new_fd(&mut self, desc: u32, min: Fd, cloexec: bool) -> Result<Fd> {
        let free = match &mut self.opened {
            Some(opened) => Some(free_slot(&mut opened.free_fds, self.fds.len())),
            None => {
                (min as usize..self.fd_limit).find(|&i| self.fds.get(i).is_none_or(Option::is_none))
            }
        };
        let fd = free.ok_or(Error::TooManyFiles)?;
        if self.fds.len() <= fd {
            self.fds.resize(fd + 1, None);
        }
        self.fds[fd] = Some((desc, cloexec));
        Ok(fd as Fd)
    }

    fn new_desc(&mut self, target: Target, flags: u32) -> u32 {
        if matches!(target, Target::Socket(_)) {
            self.socket_descs += 1;
        }
        let desc = Some(Desc {
            target,
            offset: 0,
            flags,
            refs: 1,
        });
        let at = match &mut self.opened {
            Some(opened) => {
                if let Target::Inode(ino) = target {
                    let len = opened.on.len().max(ino as usize + 1);
                    opened.on.resize(len, 0);
                    opened.on[ino as usize] += 1;
                }
                free_slot(&mut opened.free_descs, self.descs.len())
            }
            None => (self.descs.iter().position(Option::is_none)).unwrap_or(self.descs.len()),
        };
        match self.descs.get_mut(at) {
            Some(slot) => *slot = desc,
            None => self.descs.push(desc),
        }
        at as u32
    }

    /// Refuses (`IsDir`) an `openat` that creates `path` if a slash is after
    /// its name: that is a directory's, which `openat` does not make.
    pub(crate) fn makes_no_dir(
        &self,
        dirfd: Option<Fd>,
        path: &[u8],
        flags: OpenFlags,
    ) -> Result<()> {
        match flags.create && path.ends_with(b"/") && self.parent_of(dirfd, path)?.1.is_some() {
            true => Err(Error::IsDir),
            false => Ok(()),
        }
    }

    /// `openat`: opens (or creates) `path`; returns the lowest free
    /// descriptor. `access` is the raw `O_ACCMODE | O_APPEND` bits kept for
    /// `fcntl(F_GETFL)`.
    pub fn open(
        &mut self,
        dirfd: Option<Fd>,
        path: &[u8],
        flags: OpenFlags,
        access: u32,
    ) -> Result<Fd> {
        // As on Linux, nothing is made or emptied without a descriptor for it.
        if (flags.create || flags.truncate) && !self.fds_free(1) {
            return Err(Error::TooManyFiles);
        }
        if let Route::View { mount, base, rest } = self.route(dirfd, path)? {
            return self.open_view(mount, base, rest, flags, access);
        }
        self.makes_no_dir(dirfd, path, flags)?;
        if self.views.is_some() && (flags.write || flags.truncate || flags.create) {
            let (dir, _) = self.parent_of(dirfd, path)?;
            if self.snapshot_of(dir).is_some() {
                self.without_change(dirfd, path, flags)?;
            }
        }
        // One walk to create a file, not two.
        let parent = match flags.create {
            true => self.parent_of(dirfd, path)?,
            false => (ROOT, None),
        };
        let found = match (parent.1, &self.inode(parent.0).node) {
            (None, _) => self.lookup(dirfd, path),
            (Some(name), Node::Dir { entries, .. }) => {
                self.named(parent.0, entries, name).ok_or(Error::NotFound)
            }
            _ => Err(Error::NotDir),
        };
        let ino = match found {
            Ok(_) if flags.create && flags.exclusive => return Err(Error::Exists),
            Ok(ino) => ino,
            Err(Error::NotFound) if flags.create => {
                let (dir, name) = parent;
                let name = name.ok_or(Error::IsDir)?;
                if self.kept_dir(dir) {
                    return Err(Error::ReadOnly);
                }
                self.may_change(&[dir])?;
                let node = match self.disk() {
                    Some(_) => Node::Stored(Stored::default()),
                    None => Node::File(File::default()),
                };
                let ino = self.alloc_inode(Inode { links: 1, node })?;
                self.link(dir, name, ino);
                ino
            }
            Err(e) => return Err(e),
        };
        let is_dir = matches!(self.inode(ino).node, Node::Dir { .. });
        match self.inode(ino).node {
            Node::Kept(Kept::Generation) if flags.write || flags.truncate => {
                return Err(Error::ReadOnly);
            }
            Node::Socket(_) | Node::Kept(_) => return Err(Error::NoDevice),
            _ => {}
        }
        if flags.directory && !is_dir {
            return Err(Error::NotDir);
        }
        if is_dir && (flags.write || flags.truncate || flags.create) {
            return Err(Error::IsDir);
        }
        if (flags.write || flags.truncate) && self.program == Some(ino) {
            return Err(Error::TextBusy);
        }
        if flags.truncate && flags.write {
            if matches!(self.inode(ino).node, Node::File(_)) {
                self.may_replace(ino)?;
            }
            let Inode { links, node } = self.inode(ino);
            match node {
                Node::File(_) => {
                    // A new record: one other cells share is not copied.
                    let empty = Arc::new(Inode {
                        links: *links,
                        node: Node::File(File::default()),
                    });
                    self.drop_blocks(ino);
                    self.inodes[ino as usize] = Some(empty);
                }
                Node::Stored(_) => self.empty_stored(ino),
                _ => {}
            }
        }
        let desc = self.new_desc(Target::Inode(ino), access);
        self.new_fd(desc, 0, false)
            .inspect_err(|_| self.free_desc(desc))
    }

    /// Opens, read only, a new file holding `data`
    /// that no name refers to: it goes when its last descriptor closes.
    /// `flags` is [`O_PATH_FLAG`] or 0.
    /// How the kernel hands a cell a value of its own, such as its copy
    /// generation (design D22 of `add-cell-hierarchy`).
    pub fn open_data(&mut self, data: &[u8], flags: u32) -> Result<Fd> {
        let ino = self.alloc_inode(Inode {
            links: 0,
            node: Node::File(File::default()),
        })?;
        let desc = self.new_desc(Target::Inode(ino), flags);
        let Ok(fd) = self.new_fd(desc, 0, false) else {
            self.free_desc(desc);
            self.maybe_free(ino);
            return Err(Error::TooManyFiles);
        };
        for (i, block) in data.chunks(BLOCK).enumerate() {
            let written = self.write_with(fd, (i * BLOCK) as u64, block.len(), |dst| {
                dst.copy_from_slice(block);
                true
            });
            if written != Ok(Some(block.len())) {
                self.close(fd)?;
                return Err(Error::NoSpace);
            }
        }
        Ok(fd)
    }

    /// `close`.
    pub fn close(&mut self, fd: Fd) -> Result<()> {
        let d = self.description(fd)?;
        self.may_close(fd, d)?;
        self.forget_interests(|listed| listed == fd);
        self.drop_fd(fd, d);
        Ok(())
    }

    /// `close_range`: closes the descriptors open from `first` to `last`,
    /// all of them or, without memory for what that copies, none.
    pub fn close_range(&mut self, first: Fd, last: Fd) -> Result<()> {
        let gone = |fd: Fd| (first..=last).contains(&fd);
        self.may_close_all(gone)?;
        self.forget_interests(gone);
        for fd in first..last.saturating_add(1).min(self.fds.len() as Fd) {
            if let Ok(d) = self.description(fd) {
                self.drop_fd(fd, d);
            }
        }
        Ok(())
    }

    /// Whether a descriptor is marked close-on-exec.
    pub fn has_cloexec(&self) -> bool {
        self.fds.iter().flatten().any(|&(_, cloexec)| cloexec)
    }

    /// Descriptor `fd`, of description `d` and in no `epoll` list, is no more.
    fn drop_fd(&mut self, fd: Fd, d: u32) {
        self.fds[fd as usize] = None;
        if let Some(opened) = &mut self.opened {
            opened.free_fds.push(fd);
        }
        let desc = self.descs[d as usize]
            .as_mut()
            .expect("descriptions in use");
        desc.refs -= 1;
        let (last, target, flags) = (desc.refs == 0, desc.target, desc.flags);
        let view = matches!(target, Target::View(_));
        if !self.locks.is_empty() || flags & locks::FLOCK != 0 || view {
            self.leave_locks(d, last);
        }
        if last {
            self.free_desc(d);
            match target {
                Target::Inode(ino) => self.maybe_free(ino),
                Target::Socket(h) => self.released.push(h),
                Target::Console | Target::View(_) | Target::Revoked => {}
                Target::Pipe(..) | Target::Event(_) | Target::Epoll(_) | Target::Handle(_) => {
                    self.drop_end(target);
                }
            }
        }
    }

    /// `dup` (`F_DUPFD` from `min`) and `dup2`/`dup3` (`exact`).
    pub fn dup(&mut self, fd: Fd, min: Fd, exact: bool, cloexec: bool) -> Result<Fd> {
        let d = self.description(fd)?;
        if exact {
            if min as usize >= self.fd_limit {
                return Err(Error::BadFd);
            }
            if min == fd {
                return Ok(fd);
            }
            if self.description(min).is_ok() {
                self.close(min)?;
            }
        }
        let new = self.new_fd(d, min, cloexec)?;
        self.descs[d as usize]
            .as_mut()
            .expect("descriptions in use")
            .refs += 1;
        Ok(new)
    }

    /// `fcntl(F_GETFL)`.
    pub fn status_flags(&self, fd: Fd) -> Result<u32> {
        Ok(self.desc(fd)?.flags & !locks::FLOCK)
    }

    /// `fcntl(F_SETFL)`: only `O_APPEND` and `O_NONBLOCK` can change.
    pub fn set_status_flags(&mut self, fd: Fd, flags: u32) -> Result<()> {
        const CHANGEABLE: u32 = O_APPEND_FLAG | O_NONBLOCK_FLAG;
        let desc = self.desc_mut(fd)?;
        if desc.flags & O_PATH_FLAG != 0 {
            return Err(Error::BadFd);
        }
        desc.flags = (desc.flags & !CHANGEABLE) | (flags & CHANGEABLE);
        Ok(())
    }

    /// Whether `fd` is in non-blocking mode.
    pub fn nonblocking(&self, fd: Fd) -> Result<bool> {
        Ok(self.desc(fd)?.flags & O_NONBLOCK_FLAG != 0)
    }

    /// `fcntl(F_GETFD)` / `F_SETFD` (close-on-exec, kept only for `F_GETFD`).
    pub fn cloexec(&mut self, fd: Fd, set: Option<bool>) -> Result<bool> {
        let slot = index::get_mut(&mut self.fds, fd as usize)
            .and_then(Option::as_mut)
            .ok_or(Error::BadFd)?;
        if let Some(v) = set {
            slot.1 = v;
        }
        Ok(slot.1)
    }

    /// `close_range` with `CLOSE_RANGE_CLOEXEC`: marks the descriptors open
    /// from `first` to `last` close-on-exec.
    pub fn mark_cloexec(&mut self, first: Fd, last: Fd) {
        let all = self.fds.iter_mut().take((last as usize).saturating_add(1));
        for slot in all.skip(first as usize).flatten() {
            slot.1 = true;
        }
    }

    fn file_of(&self, fd: Fd) -> Result<(Ino, &File, &Desc)> {
        let desc = self.desc(fd)?;
        let Target::Inode(ino) = desc.target else {
            return Err(Error::Invalid);
        };
        match &self.inode(ino).node {
            Node::File(f) => Ok((ino, f, desc)),
            Node::Device(_) => Err(Error::Invalid),
            _ => Err(Error::IsDir),
        }
    }

    /// Where a read on `fd` starts: `offset`, or the description's offset.
    /// Fails for descriptors that cannot be read as a file.
    pub fn read_position(&self, fd: Fd, offset: Option<u64>) -> Result<u64> {
        if self.views.is_some()
            && let Some(file) = self.through(fd)?
        {
            let desc = self.desc(fd)?;
            file.read(|t, fd| t.file(fd).map(|_| ()))?;
            if desc.flags & 3 == 1 {
                return Err(Error::BadFd); // O_WRONLY
            }
            return Ok(offset.unwrap_or(desc.offset));
        }
        let (_, _, desc) = self.file_of(fd)?;
        if desc.flags & 3 == 1 {
            return Err(Error::BadFd); // O_WRONLY
        }
        Ok(offset.unwrap_or(desc.offset))
    }

    /// Where a write on `fd` starts: `offset`, the end with `O_APPEND`, or the
    /// description's offset. Fails for descriptors not open for writing as a
    /// file.
    pub fn write_position(&self, fd: Fd, offset: Option<u64>) -> Result<u64> {
        let through = match self.views {
            Some(_) => self.through(fd)?,
            None => None,
        };
        if self.desc(fd)?.flags & 3 == 0 {
            return Err(Error::BadFd); // O_RDONLY (directories included)
        }
        if let Some(file) = through {
            let desc = self.desc(fd)?;
            let size = file.read(|t, fd| t.file(fd).map(|(_, size)| size))?;
            return Ok(match offset {
                Some(at) => at,
                None if desc.flags & O_APPEND_FLAG != 0 => size,
                None => desc.offset,
            });
        }
        let (_, file, desc) = self.file_of(fd)?;
        Ok(match offset {
            Some(at) => at,
            None if desc.flags & O_APPEND_FLAG != 0 => file.size,
            None => desc.offset,
        })
    }

    /// Moves the offset of `fd`'s description (after a read or write that
    /// passed explicit positions).
    pub fn set_offset(&mut self, fd: Fd, offset: u64) -> Result<()> {
        self.desc_mut(fd)?.offset = offset;
        Ok(())
    }

    /// Hands `drain` the file bytes of `fd` from `at`, at most `len` and
    /// within one block (holes read as zeros); returns how many, 0 at the
    /// end, or `None` if `drain` refused them. The offset does not move.
    pub fn read_with(
        &self,
        fd: Fd,
        at: u64,
        len: usize,
        drain: impl FnOnce(&[u8]) -> bool,
    ) -> Result<Option<usize>> {
        if self.views.is_some()
            && let Some(file) = self.through(fd)?
        {
            if file.stored() {
                return file.with(|t, fd| t.read_stored(fd, at, len, drain));
            }
            return file.read(|t, fd| Ok(t.file_of(fd)?.1.read_with(at, len, drain)));
        }
        let (_, file, _) = self.file_of(fd)?;
        Ok(file.read_with(at, len, drain))
    }

    /// The most a write at byte `at` of file `fd`, within one block, adds
    /// to what the files hold ([`charged`](Self::charged)): nothing in a
    /// block it has, else a block and the slots its list grows by. And whether
    /// others hold the block, which the write then copies.
    pub fn write_cost(&self, fd: Fd, at: u64) -> (u64, bool) {
        if self.views.is_some()
            && let Ok(Some(file)) = self.through(fd)
        {
            // Data of a volume on disk takes no memory of the cell.
            return match file.stored() {
                true => (0, false),
                false => file.read(|t, fd| t.write_cost(fd, at)),
            };
        }
        // Past the largest file the write fails.
        let b = (at.min(DATA_MAX) / BLOCK as u64) as usize;
        let more = match self.file_of(fd) {
            Ok((ino, file, _)) => match index::get(&file.blocks, b) {
                Some(Some(block)) => return (0, self.others_hold(ino, block)),
                Some(None) => BLOCK as u64,
                None => BLOCK as u64 + (b + 1 - file.blocks.len()) as u64 * SLOT_COST,
            },
            Err(_) => BLOCK as u64,
        };
        (more, false)
    }

    /// Whether anything besides file `ino` holds its `block`.
    #[inline]
    fn others_hold(&self, ino: Ino, block: &Shared) -> bool {
        Arc::strong_count(self.record(ino)) > 1 || held_elsewhere(block)
    }

    /// Whether [`truncate`](Self::truncate) of `fd` to `size` copies a block
    /// other files hold, to clear its end.
    pub fn truncate_copies(&self, fd: Fd, size: u64) -> bool {
        if self.views.is_some()
            && let Ok(Some(file)) = self.through(fd)
        {
            return file.read(|t, fd| t.disk().is_none() && t.truncate_copies(fd, size));
        }
        let Ok((ino, file, _)) = self.file_of(fd) else {
            return false;
        };
        let (b, keep) = ((size / BLOCK as u64) as usize, size as usize % BLOCK);
        match index::get(&file.blocks, b) {
            Some(Some(block)) if keep != 0 => {
                block[keep..].iter().any(|&b| b != 0) && self.others_hold(ino, block)
            }
            _ => false,
        }
    }

    /// Hands `fill` the file bytes of `fd` from `at`, at most `len` and
    /// within one block, to overwrite; returns how many, or `None` if `fill`
    /// failed (then the file is as before). The offset does not move.
    pub fn write_with(
        &mut self,
        fd: Fd,
        at: u64,
        len: usize,
        fill: impl FnOnce(&mut [u8]) -> bool,
    ) -> Result<Option<usize>> {
        if self.views.is_some() && self.through(fd)?.is_some() {
            return self.write_through(fd, at, len, fill);
        }
        let (ino, file, _) = self.file_of(fd)?;
        let (b, off) = (at as usize / BLOCK, at as usize % BLOCK);
        let n = (BLOCK - off).min(len);
        let end = at
            .checked_add(n as u64)
            .filter(|&end| end <= DATA_MAX)
            .ok_or(Error::TooBig)?;
        if n == 0 {
            return Ok(Some(0));
        }
        let new = index::get(&file.blocks, b).is_none_or(Option::is_none);
        if new && self.used >= DATA_MAX / BLOCK as u64 {
            return Err(Error::NoSpace);
        }
        self.may_grow(ino, b)?;
        let Node::File(file) = &mut self.inode_mut(ino).node else {
            return Err(Error::IsDir);
        };
        let slots = file.blocks.len();
        if slots <= b {
            file.blocks.resize(b + 1, None);
        }
        let slot = index::get_mut(&mut file.blocks, b).expect("resized to hold it");
        let block = slot.get_or_insert_with(|| Arc::new(Box::new([0; BLOCK])));
        if !fill(&mut Arc::make_mut(block)[off..off + n]) {
            if new {
                // Nothing was written: no block, and no block list past the end.
                file.blocks[b] = None;
                file.cut(slots);
            }
            return Ok(None);
        }
        file.size = file.size.max(end);
        file.public = false;
        if new {
            self.used += 1;
            // The block fills a hole, or ends the list after new ones.
            self.holes += (b + 1).max(slots) as u64 - slots as u64;
            self.holes -= 1;
        }
        Ok(Some(n))
    }

    /// `read`/`pread64` into `out`, at `offset` or the description's offset
    /// (which then advances). Returns bytes read (0 at the end).
    pub fn read(&mut self, fd: Fd, out: &mut [u8], offset: Option<u64>) -> Result<usize> {
        let start = self.read_position(fd, offset)?;
        let mut done = 0;
        while done < out.len() {
            let dst = &mut out[done..];
            let got = self.read_with(fd, start + done as u64, dst.len(), |src| {
                dst[..src.len()].copy_from_slice(src);
                true
            })?;
            match got {
                Some(n) if n > 0 => done += n,
                _ => break,
            }
        }
        if offset.is_none() {
            self.set_offset(fd, start + done as u64)?;
        }
        Ok(done)
    }

    /// Writes `data` at `offset` (or at the description's offset, or at the
    /// end with `O_APPEND`); returns bytes written (fewer if the data bound
    /// is reached part way).
    pub fn write(&mut self, fd: Fd, data: &[u8], offset: Option<u64>) -> Result<usize> {
        let start = self.write_position(fd, offset)?;
        let mut done = 0;
        while done < data.len() {
            let src = &data[done..];
            let wrote = self.write_with(fd, start + done as u64, src.len(), |dst| {
                dst.copy_from_slice(&src[..dst.len()]);
                true
            });
            match wrote {
                Ok(Some(n)) => done += n,
                Ok(None) => break,
                Err(e) if done == 0 => return Err(e),
                Err(_) => break,
            }
        }
        if offset.is_none() {
            self.set_offset(fd, start + done as u64)?;
        }
        Ok(done)
    }

    /// `lseek`.
    pub fn seek(&mut self, fd: Fd, offset: i64, whence: Whence) -> Result<u64> {
        let size = match self.desc(fd)?.target {
            Target::Inode(ino) => match &self.inode(ino).node {
                Node::File(f) => f.size,
                _ => 0,
            },
            Target::View(_) | Target::Revoked => {
                let file = self.through(fd)?.ok_or(Error::Io)?;
                file.read(|t, fd| match t.file(fd) {
                    Err(Error::Io) => Err(Error::Io),
                    file => Ok(file.map_or(0, |(_, size)| size)),
                })?
            }
            _ => return Err(Error::Invalid), // ESPIPE on Linux; checked by callers
        };
        let desc = self.desc_mut(fd)?;
        let base = match whence {
            Whence::Set => 0,
            Whence::Current => desc.offset as i64,
            Whence::End => size as i64,
        };
        let new = base
            .checked_add(offset)
            .filter(|&o| o >= 0)
            .ok_or(Error::Invalid)?;
        let moved = desc.offset != new as u64;
        desc.offset = new as u64;
        if moved && !self.places.is_empty() {
            let d = self.description(fd)?;
            self.set_place(d, None);
        }
        Ok(new as u64)
    }

    /// `ftruncate`.
    pub fn truncate(&mut self, fd: Fd, size: u64) -> Result<()> {
        if self.views.is_some()
            && let Some(file) = self.through(fd)?
        {
            self.may_write(fd, file)?;
            let done = file.change(self.room, |t, fd| match t.disk() {
                Some(_) => t.truncate_stored(fd, size),
                None => t.truncate(fd, size),
            });
            return self.changed(done);
        }
        let (ino, _, desc) = self.file_of(fd)?;
        if desc.flags & 3 == 0 {
            return Err(Error::Invalid);
        }
        if size > DATA_MAX {
            return Err(Error::TooBig);
        }
        self.may_change(&[ino])?;
        let Node::File(file) = &mut self.inode_mut(ino).node else {
            return Err(Error::IsDir);
        };
        let blocks = (size as usize).div_ceil(BLOCK);
        let (dropped, holes, kept) = file.cut(blocks);
        // Bytes past the new end of its last block must read as zero later.
        let keep = size as usize % BLOCK;
        if keep != 0
            && file.blocks.len() == blocks
            && let Some(last) = &mut file.blocks[blocks - 1]
            && last[keep..].iter().any(|&b| b != 0)
        {
            Arc::make_mut(last)[keep..].fill(0);
        }
        file.size = size;
        file.public = false;
        self.used -= dropped;
        self.holes -= holes;
        self.kept += kept;
        Ok(())
    }

    fn stat_of(&self, ino: Ino) -> Stat {
        let inode = self.inode(ino);
        Stat {
            ino: ino as u64 + 1,
            kind: kind_of(inode),
            links: match &inode.node {
                Node::Dir { entries, .. } => {
                    let kernel = self.kernel_names(ino).iter().map(|n| &n.1);
                    2 + (entries.values().chain(kernel))
                        .filter(|&&i| matches!(self.inode(i).node, Node::Dir { .. }))
                        .count() as u32
                }
                _ => inode.links,
            },
            size: match &inode.node {
                Node::File(f) => f.size,
                Node::Stored(f) => f.size,
                Node::Dir { .. } => BLOCK as u64,
                Node::Socket(_) | Node::Device(_) => 0,
                Node::Kept(k) => k.size(),
            },
        }
    }

    /// `fstat` (`None` for the console). Objects other than inodes report
    /// their kind and a number of their own among this cell's: a socket its
    /// description's, as the kernel's number would tell how many sockets
    /// every cell holds (change `socket-numbers-per-cell`).
    pub fn fstat(&self, fd: Fd) -> Result<Option<Stat>> {
        let object = |index: u32, kind| {
            Some(Stat {
                ino: (1 << 32) + u64::from(index),
                kind,
                links: 1,
                size: 0,
            })
        };
        Ok(match self.desc(fd)?.target {
            Target::Console => None,
            Target::Inode(ino) => Some(self.stat_of(ino)),
            Target::Pipe(i, _) => object(i, Kind::Pipe),
            Target::Event(i) => object(i, Kind::Event),
            Target::Epoll(i) => object(i, Kind::Epoll),
            Target::Handle(i) => object(i, Kind::Handle),
            Target::Socket(_) => object(self.description(fd)?, Kind::Socket),
            Target::View(_) | Target::Revoked => {
                return Self::fstat_view(self.through(fd)?.ok_or(Error::Io)?);
            }
        })
    }

    /// The regular file `fd` is open on, and its size, for mapping it.
    pub fn file(&self, fd: Fd) -> Result<(Ino, u64)> {
        if self.views.is_some() && self.through(fd)?.is_some() {
            return Err(Error::NoDevice); // a live view's file is not mapped
        }
        let Target::Inode(ino) = self.desc(fd)?.target else {
            return Err(Error::Invalid);
        };
        match &self.inode(ino).node {
            Node::File(f) => Ok((ino, f.size)),
            Node::Stored(f) => {
                self.disk_works()?;
                Ok((ino, f.size))
            }
            _ => Err(Error::IsDir),
        }
    }

    /// The regular file `path` names, and its size.
    pub fn file_at(&self, path: &[u8]) -> Result<(Ino, u64)> {
        let ino = self.program(None, path)?;
        Ok((ino, self.hold(ino)?.size()))
    }

    /// What `path` names from `dir`, if a program can start from there.
    fn program(&self, dir: Option<Fd>, path: &[u8]) -> Result<Ino> {
        match self.route(dir, path)? {
            Route::View { .. } => Err(Error::NoDevice),
            _ => self.lookup(dir, path),
        }
    }

    fn hold(&self, ino: Ino) -> Result<HeldFile> {
        match &self.inode(ino).node {
            Node::File(_) => Ok(HeldFile(self.record(ino).clone(), ino)),
            Node::Dir { .. } => Err(Error::IsDir),
            Node::Stored(_) | Node::Socket(_) | Node::Kept(_) | Node::Device(_) => {
                Err(Error::NoDevice)
            }
        }
    }

    /// The regular file `path` names, from directory `dir`, held as it is
    /// now (to start a program from it).
    pub fn held_file(&self, dir: Option<Fd>, path: &[u8]) -> Result<HeldFile> {
        self.hold(self.program(dir, path)?)
    }

    /// The regular file open as `fd`, as [`held_file`](Self::held_file).
    pub fn held_fd(&self, fd: Fd) -> Result<HeldFile> {
        match self.desc(fd)?.target {
            Target::Inode(ino) => self.hold(ino),
            _ => Err(Error::NoDevice),
        }
    }

    /// Page `index` (of [`BLOCK`] bytes) of regular file `ino`, as it is
    /// now; [`Error::BadFd`] if `ino` is no regular file.
    pub fn page(&self, ino: Ino, index: u64) -> Result<Page> {
        match self.inodes.get(ino as usize).and_then(Option::as_deref) {
            Some(Inode {
                node: Node::File(file),
                ..
            }) => Ok(file.page(index)),
            _ => Err(Error::BadFd),
        }
    }

    /// Makes every regular file public (design D21 of `add-cell-hierarchy`):
    /// the host publishes these files, the same for every cell given them
    /// and holding no secret. A write or truncation makes a file private
    /// again, in the cell that does it.
    pub fn publish(&mut self) {
        for ino in 0..self.inodes.len() as Ino {
            let private = matches!(
                self.inodes[ino as usize].as_deref().map(|i| &i.node),
                Some(Node::File(f)) if !f.public
            );
            if private && let Node::File(f) = &mut self.inode_mut(ino).node {
                f.public = true;
            }
        }
    }

    /// Every regular file, by inode, with its size.
    pub fn files(&self) -> impl Iterator<Item = (Ino, u64)> + '_ {
        self.inodes
            .iter()
            .enumerate()
            .filter_map(|(ino, i)| match i.as_deref().map(|i| &i.node) {
                Some(Node::File(f)) => Some((ino as Ino, f.size)),
                _ => None,
            })
    }

    /// `newfstatat` / `stat` by path.
    pub fn stat(&self, dirfd: Option<Fd>, path: &[u8]) -> Result<Stat> {
        if let Route::View { mount, base, rest } = self.route(dirfd, path)? {
            return self.stat_view(mount, base, rest);
        }
        Ok(self.stat_of(self.lookup(dirfd, path)?))
    }

    /// `mkdirat`.
    pub fn mkdir(&mut self, dirfd: Option<Fd>, path: &[u8]) -> Result<()> {
        if let Route::View { mount, base, rest } = self.route(dirfd, path)? {
            return self.mkdir_view(mount, base, rest);
        }
        let (dir, name) = self.parent_of(dirfd, path)?;
        let name = name.ok_or(Error::Exists)?;
        let Node::Dir { entries, .. } = &self.inode(dir).node else {
            return Err(Error::NotDir);
        };
        if self.named(dir, entries, name).is_some() {
            return Err(Error::Exists);
        }
        if self.kept_dir(dir) || self.snapshot_of(dir).is_some() {
            return Err(Error::ReadOnly);
        }
        self.may_change(&[dir])?;
        let ino = self.alloc_inode(Inode {
            links: 1,
            node: Node::Dir {
                entries: BTreeMap::new(),
                parent: dir,
            },
        })?;
        self.link(dir, name, ino);
        Ok(())
    }

    /// `unlinkat`: a file (`rmdir` false) or an empty directory (true).
    pub fn unlink(&mut self, dirfd: Option<Fd>, path: &[u8], rmdir: bool) -> Result<()> {
        if let Route::View { mount, base, rest } = self.route(dirfd, path)? {
            return self.unlink_view(mount, base, rest, rmdir);
        }
        let (dir, name) = self.parent_of(dirfd, path)?;
        let Some(name) = name else {
            return Err(if rmdir { Error::Busy } else { Error::IsDir });
        };
        let Node::Dir { entries, .. } = &self.inode(dir).node else {
            return Err(Error::NotDir);
        };
        let ino = self.named(dir, entries, name).ok_or(Error::NotFound)?;
        // A slash after the name asks for a directory.
        let slash = path.ends_with(b"/");
        if ino == dev::DEV {
            return Err(if rmdir { Error::Busy } else { Error::IsDir });
        }
        if self.kept_dir(dir) || Some(ino) == self.rhizo {
            return self.unlink_kept(dir, ino, rmdir || slash);
        }
        if self.views.is_some() {
            if self.mount_root(ino) {
                return Err(Error::Busy);
            }
            if self.snapshot_of(dir).is_some() {
                return Err(Error::ReadOnly);
            }
        }
        match (&self.inode(ino).node, rmdir) {
            (Node::Dir { entries, .. }, true) if !entries.is_empty() => {
                return Err(Error::NotEmpty);
            }
            (Node::Dir { .. }, true) if ino == self.cwd => return Err(Error::Busy),
            (Node::Dir { .. }, false) => return Err(Error::IsDir),
            (Node::Dir { .. }, true) => {}
            (_, true) => return Err(Error::NotDir),
            _ if slash => return Err(Error::NotDir),
            _ => {}
        }
        let stays = self.stays(ino);
        self.may_change(&[dir, if stays { ino } else { dir }])?;
        self.unlink_name(dir, name);
        self.unnamed(ino, stays);
        Ok(())
    }

    /// `renameat`: moves `old` to `new`, replacing a file or an empty
    /// directory there.
    pub fn rename(
        &mut self,
        olddir: Option<Fd>,
        old: &[u8],
        newdir: Option<Fd>,
        new: &[u8],
    ) -> Result<()> {
        self.rename_with(olddir, old, newdir, new, true)
    }

    /// `renameat2` with `RENAME_NOREPLACE`: as [`rename`](Self::rename),
    /// but `Exists`, changing nothing, if `new` is taken.
    pub fn rename_new(
        &mut self,
        olddir: Option<Fd>,
        old: &[u8],
        newdir: Option<Fd>,
        new: &[u8],
    ) -> Result<()> {
        self.rename_with(olddir, old, newdir, new, false)
    }

    fn rename_with(
        &mut self,
        olddir: Option<Fd>,
        old: &[u8],
        newdir: Option<Fd>,
        new: &[u8],
        replace: bool,
    ) -> Result<()> {
        let from = self.route(olddir, old)?;
        let to = self.route(newdir, new)?;
        if matches!(from, Route::View { .. }) || matches!(to, Route::View { .. }) {
            return self.rename_view(from, to, replace);
        }
        let (from_dir, from_name) = self.parent_of(olddir, old)?;
        let from_name = from_name.ok_or(Error::Busy)?;
        let Node::Dir { entries, .. } = &self.inode(from_dir).node else {
            return Err(Error::NotDir);
        };
        let ino = self.named(from_dir, entries, from_name);
        let ino = ino.ok_or(Error::NotFound)?;
        let (to_dir, to_name) = self.parent_of(newdir, new)?;
        let to_name = to_name.ok_or(match replace {
            true => Error::Busy,
            false => Error::Exists,
        })?;
        if self.kept_dir(from_dir) || self.kept_dir(to_dir) {
            return Err(Error::ReadOnly);
        }
        if self.holds_rhizo(ino) || ino == dev::DEV {
            return Err(Error::Busy);
        }
        if self.views.is_some() {
            let view = self.snapshot_of(from_dir);
            if view != self.snapshot_of(to_dir) {
                return Err(Error::CrossDevice);
            }
            if view.is_some() {
                return Err(Error::ReadOnly);
            }
            if self.mount_root(ino) {
                return Err(Error::Busy);
            }
        }
        if !replace
            && let Node::Dir { entries, .. } = &self.inode(to_dir).node
            && self.named(to_dir, entries, to_name).is_some()
        {
            return Err(Error::Exists);
        }
        let moving_dir = matches!(self.inode(ino).node, Node::Dir { .. });
        if !moving_dir && (old.ends_with(b"/") || new.ends_with(b"/")) {
            return Err(Error::NotDir);
        }
        if moving_dir {
            // A directory cannot move into itself or below.
            let mut at = to_dir;
            loop {
                if at == ino {
                    return Err(Error::Invalid);
                }
                let Node::Dir { parent, .. } = self.inode(at).node else {
                    break;
                };
                if at == ROOT {
                    break;
                }
                at = parent;
            }
        }
        let Node::Dir { entries, .. } = &self.inode(to_dir).node else {
            return Err(Error::NotDir);
        };
        let target = self.named(to_dir, entries, to_name);
        if let Some(target) = target {
            if target == dev::DEV {
                return Err(Error::Busy);
            }
            if target == ino {
                return Ok(());
            }
            if self.views.is_some() && self.mount_root(target) {
                return Err(Error::Busy);
            }
            match (&self.inode(target).node, moving_dir) {
                (Node::Dir { .. }, false) => return Err(Error::IsDir),
                (Node::Dir { entries, .. }, true) if !entries.is_empty() => {
                    return Err(Error::NotEmpty);
                }
                (Node::Dir { .. }, true) if target == self.cwd => return Err(Error::Busy),
                (Node::Dir { .. }, true) => {}
                (_, true) => return Err(Error::NotDir),
                _ => {}
            }
        }
        let stays = target.filter(|&t| self.stays(t));
        self.may_change(&[
            from_dir,
            to_dir,
            if moving_dir { ino } else { from_dir },
            stays.unwrap_or(from_dir),
        ])?;
        if let Some(target) = target {
            self.unlink_name(to_dir, to_name);
            self.unnamed(target, stays.is_some());
        }
        self.unlink_name(from_dir, from_name);
        self.link(to_dir, to_name, ino);
        if moving_dir && let Node::Dir { parent, .. } = &mut self.inode_mut(ino).node {
            *parent = to_dir;
        }
        Ok(())
    }

    /// `getcwd`: the absolute path of the working directory.
    pub fn getcwd(&self) -> Vec<u8> {
        let mut path = self.path_of(self.cwd);
        match self.view_cwd() {
            Some(inside) if inside != b"/" && path == b"/" => inside,
            Some(inside) if inside != b"/" => {
                path.extend_from_slice(&inside);
                path
            }
            _ => path,
        }
    }

    /// `chdir`.
    pub fn chdir(&mut self, path: &[u8]) -> Result<()> {
        self.chdir_at(None, path)
    }

    /// `fchdir`: to the directory `fd` is open on.
    pub fn fchdir(&mut self, fd: Fd) -> Result<()> {
        self.chdir_at(Some(fd), b".")
    }

    fn chdir_at(&mut self, dirfd: Option<Fd>, path: &[u8]) -> Result<()> {
        if let Route::View { mount, base, rest } = self.route(dirfd, path)? {
            return self.chdir_view(mount, base, rest);
        }
        let ino = self.lookup(dirfd, path)?;
        let inode = self.inode(ino);
        if !matches!(inode.node, Node::Dir { .. }) {
            return Err(Error::NotDir);
        }
        if inode.links == 0 {
            return Err(Error::NotFound); // removed since `fd` was opened
        }
        self.leave_view_cwd();
        self.cwd = ino;
        Ok(())
    }

    /// `getdents64`: entries of directory `fd` from its offset (an entry
    /// index; `.` and `..` first), handed to `emit` until it returns `false`
    /// (no room); the offset advances past those taken. Names come in their
    /// order from the one after the last given, so one that stays is given
    /// once, whatever else is made or removed. Holds at most [`PLACE_MAX`]
    /// bytes more ([`charged`](Self::charged)).
    pub fn read_dir(&mut self, fd: Fd, emit: impl FnMut(&DirEntry) -> bool) -> Result<usize> {
        Ok(self.read_dir_with(fd, true, emit)?.unwrap_or(0))
    }

    /// [`read_dir`](Self::read_dir) that holds nothing more, for a cell with
    /// no memory left: `None`, moving nothing, if it would stop among the
    /// names, with no place to go on from. At the end the offset is the
    /// entries given, as if none had gone: a cell that removes what it read
    /// then reads nothing more, and one that makes names may miss some or
    /// read some again.
    pub fn read_dir_to_end(
        &mut self,
        fd: Fd,
        emit: impl FnMut(&DirEntry) -> bool,
    ) -> Result<Option<usize>> {
        self.read_dir_with(fd, false, emit)
    }

    fn read_dir_with(
        &mut self,
        fd: Fd,
        keep: bool,
        mut emit: impl FnMut(&DirEntry) -> bool,
    ) -> Result<Option<usize>> {
        let mut ended = true;
        let mut emit = |e: &DirEntry| {
            ended = emit(e);
            ended
        };
        let d = self.description(fd)?;
        let desc = self.desc(fd)?;
        if desc.flags & O_PATH_FLAG != 0 {
            return Err(Error::BadFd);
        }
        let (start, place) = (desc.offset, self.place(d));
        let (taken, last) = match desc.target {
            Target::Inode(ino) => self.entries_from(ino, start, place, &mut emit)?,
            Target::View(_) | Target::Revoked => {
                self.entries_of_view(fd, start, place, &mut emit)?
            }
            _ => return Err(Error::NotDir),
        };
        if taken > 0 {
            let offset = start + taken as u64;
            // `.` and `..` are no place among the names.
            let among = offset > 2;
            if among && !keep && !ended {
                return Ok(None);
            }
            self.desc_mut(fd)?.offset = offset;
            self.set_place(d, last.filter(|_| among && keep));
        }
        Ok(Some(taken))
    }

    /// Where [`read_dir`](Self::read_dir) of `fd` goes on from, to go back
    /// to with [`set_dir_place`](Self::set_dir_place).
    pub fn dir_place(&self, fd: Fd) -> Result<DirPlace> {
        let place = self.place(self.description(fd)?).map(<[u8]>::to_vec);
        Ok(DirPlace(self.desc(fd)?.offset, place))
    }

    /// Takes `fd` back to `place`, which [`dir_place`](Self::dir_place) gave.
    pub fn set_dir_place(&mut self, fd: Fd, DirPlace(offset, place): DirPlace) {
        if let (Ok(d), Ok(desc)) = (self.description(fd), self.desc_mut(fd)) {
            desc.offset = offset;
            self.set_place(d, place);
        }
    }

    /// The entries of directory `ino` after `place`, or from the entry
    /// `start` without one, handed to `emit` until it returns `false`: how
    /// many, and the last one's name.
    pub(crate) fn entries_from(
        &self,
        ino: Ino,
        start: u64,
        place: Option<&[u8]>,
        emit: &mut dyn FnMut(&DirEntry) -> bool,
    ) -> Result<(usize, Option<Vec<u8>>)> {
        let Node::Dir { entries, parent } = &self.inode(ino).node else {
            return Err(Error::NotDir);
        };
        let (skip, from) = match place {
            Some(name) => (0, Bound::Excluded(name)),
            None => ((start as usize).saturating_sub(2), Bound::Unbounded),
        };
        let dots = [(&b"."[..], ino), (&b".."[..], *parent)];
        let own = entries.range::<[u8], _>((from, Bound::Unbounded));
        let mut own = own.map(|(n, &i)| (&n[..], i)).peekable();
        // The kernel's names, each in its place among them.
        let kernel = self.kernel_names(ino).iter().copied();
        let mut kernel = kernel.filter(|e| place.is_none_or(|p| e.0 > p)).peekable();
        let named = core::iter::from_fn(|| match (own.peek(), kernel.peek()) {
            (Some(o), Some(k)) if k.0 < o.0 => kernel.next(),
            (None, _) => kernel.next(),
            _ => own.next(),
        });
        let all = dots
            .into_iter()
            .skip(start as usize)
            .chain(named.skip(skip));
        let mut taken = 0;
        let mut last = None;
        for (name, i) in all {
            let entry = DirEntry {
                ino: i as u64 + 1,
                kind: kind_of(self.inode(i)),
                name: name.to_vec(),
                next: start + taken as u64 + 1,
            };
            if !emit(&entry) {
                break;
            }
            taken += 1;
            last = Some(entry.name);
        }
        Ok((taken, last))
    }

    /// Creates `path` with `data`, making its directories (host seeding of a
    /// cell's initial files).
    pub fn put_file(&mut self, path: &[u8], data: &[u8]) -> Result<()> {
        self.unasked(|t| t.put_file_in(path, data))
    }

    /// As [`put_file`](Self::put_file), into the files of a cell that runs:
    /// `NoMemory`, with nothing changed, without room for the directory and
    /// the file it would copy.
    pub fn write_file(&mut self, path: &[u8], data: &[u8]) -> Result<()> {
        let mut changed = [ROOT; 2];
        for part in path.split(|&b| b == b'/').filter(|p| !p.is_empty()) {
            let dir = changed[0];
            match self.step(dir, part) {
                Ok(next) => changed = [next; 2],
                Err(_) => {
                    if let Node::Dir { entries, .. } = &self.inode(dir).node {
                        changed[1] = entries.get(part).copied().unwrap_or(dir);
                    }
                    break;
                }
            }
        }
        if changed[0] == dev::DEV {
            return Err(Error::ReadOnly);
        }
        // A volume asks for its own, not for the directory it is mounted on.
        if let view::Route::Own = self.route(None, path)? {
            self.may_change(&changed)?;
        }
        self.put_file_in(path, data)
    }

    /// The most [`write_file`](Self::write_file) of `len` bytes to `path`
    /// adds: the memory it takes, and what these tables then hold more
    /// ([`charged`](Self::charged)). A file it writes over gives its blocks
    /// back, but memory only for those nothing else holds. Through a view it
    /// may add less.
    pub fn write_file_cost(&self, path: &[u8], len: usize) -> (u64, u64) {
        let mut parts = path.split(|&b| b == b'/').filter(|p| !p.is_empty());
        let (mut dir, mut names, mut old) = (ROOT, 0, None);
        while let Some(part) = parts.next() {
            match self.step(dir, part) {
                Ok(next) => dir = next,
                Err(Error::NotDir) => {
                    if let Node::Dir { entries, .. } = &self.inode(dir).node {
                        old = entries.get(part).copied();
                    }
                    break;
                }
                Err(_) => {
                    let missing = core::iter::once(part).chain(parts);
                    names = missing.map(|p| NAME_COST + p.len() as u64).sum();
                    break;
                }
            }
        }
        let (block, blocks) = (BLOCK as u64, len.div_ceil(BLOCK) as u64);
        let (mut held, mut freed) = (0, 0);
        if let Some(ino) = old
            && let Node::File(file) = &self.inode(ino).node
        {
            let (kept, holes) = file.held();
            let own = |b: &&Shared| !self.others_hold(ino, b);
            let alone = file.blocks.iter().flatten().filter(own).count() as u64;
            let slots = (kept + holes) * SLOT_COST;
            (held, freed) = (kept * block + slots, alone * block + slots);
        }
        let new = names + blocks * (block + SLOT_COST);
        (new.saturating_sub(freed), new.saturating_sub(held))
    }

    fn put_file_in(&mut self, path: &[u8], data: &[u8]) -> Result<()> {
        let mut prefix = Vec::new();
        let parts: Vec<&[u8]> = path
            .split(|&b| b == b'/')
            .filter(|p| !p.is_empty())
            .collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            prefix.push(b'/');
            prefix.extend_from_slice(part);
            match self.mkdir(None, &prefix) {
                Ok(()) | Err(Error::Exists) => {}
                Err(e) => return Err(e),
            }
        }
        let flags = OpenFlags {
            write: true,
            create: true,
            truncate: true,
            ..OpenFlags::default()
        };
        let fd = self.open(None, path, flags, 1)?;
        let written = self.write(fd, data, None);
        self.close(fd)?;
        written.map(|_| ())
    }

    /// Bytes of file data this cell holds, blocks it shares with a fork
    /// included (what [`DATA_MAX`] limits).
    pub fn data_bytes(&self) -> u64 {
        self.used * BLOCK as u64
    }
}

fn kind_of(inode: &Inode) -> Kind {
    match inode.node {
        Node::Dir { .. } => Kind::Dir,
        Node::File(_) | Node::Stored(_) => Kind::File,
        Node::Socket(_) => Kind::Socket,
        Node::Kept(k) => k.kind(),
        Node::Device(d) => Kind::Device(d),
    }
}

#[cfg(test)]
mod copies_tests;
#[cfg(test)]
mod dev_tests;
#[cfg(test)]
mod io_tests;
#[cfg(test)]
mod locks_tests;
#[cfg(test)]
mod locks_volume_tests;
#[cfg(test)]
mod rhizo_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod view_tests;
