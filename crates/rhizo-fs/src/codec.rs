//! Encoding of a cell's file system for its snapshot (design D3): explicit
//! little endian, every index checked on decode so a corrupt snapshot is
//! refused instead of trusted.
//!
//! Layout: `cwd: u32`, then the inode table (`count: u32`, per slot a
//! present byte, then `kind: u8` (0 directory, 1 file, 2 socket, 3 entry
//! of `/run/rhizo`, 4 the directory `/run/rhizo`, and in format version 13
//! 5 the root of a snapshot view and 6 a live view's mount point),
//! `links: u32`, and for a directory (any of those kinds) `parent: u32`,
//! `entries: u32`, each `len: u16, name, ino: u32`, then for a live
//! view's mount point `write: u8` and `owner: u8`; for a file `size: u64`, `blocks: u32`, each a present
//! byte and 4096 bytes when present; for a socket `name: u64`; for an entry
//! of `/run/rhizo` `tag: u8`, 0 a socket then its index `u32` among the
//! socket records, as a description's, 1 the inbox, 2 the copy
//! generation),
//! the descriptions (`count: u32`, per slot a present byte, then the target
//! (`tag: u8`: 0 console, 1 inode, 2 pipe read end, 3 pipe write end,
//! 4 event counter, 5 `epoll`, 6 socket, 7 (version 13) opened through a
//! live view or revoked, 8 (version 20) open on a volume on disk,
//! 9 (version 22) a cell handle's entry opened with `O_PATH`; then
//! `index: u32` but for the console, 7 and 8, and for 8 `at: u32`, the
//! inode of its live mount point, `ino: u32` and `made: u64`, the node in
//! the volume and the commit that made it), `offset: u64`, `flags: u32`, `refs: u32`), the descriptors
//! (`count: u32`, per slot a present byte, then `desc: u32`, `cloexec: u8`)
//! and the objects (`count: u32`, per slot a present byte, then `kind: u8`:
//! 0 pipe, `readers: u32`, `writers: u32`, `len: u32`, bytes; 1 event
//! counter, `count: u64`, `semaphore: u8`; 2 `epoll`, `entries: u32`, each
//! `fd: u32`, `events: u32`, `data: u64`; 3 (version 22) the label of a
//! description 9, `len: u8`, bytes), then the host's input pipe
//! (`u32`: the object index, `u32::MAX` for none; design D1 of
//! `add-interactive-chat`), and last, only for a working directory on a
//! volume on disk (version 20), its `at`, `ino` and `made`. A socket target's index is the kernel's
//! business (a snapshot's socket record). A cell handle of `/run/rhizo`
//! (a grant) is not encoded: grants carry no authority across a snapshot
//! (design D13 of `add-cell-hierarchy`), so its name and inode are left
//! out. A descriptor of one (9) names a label and carries no authority
//! either: a signal through it needs a handle of that label (design D11 of
//! `add-signals`).
//!
//! Views (format version 13, design D11 of `add-cell-hierarchy`): a
//! snapshot view is its files, its root marked read-only (kind 5). A live
//! view's mount point (kind 6) holds the volume's files when the cell owns
//! it, numbered after the cell's own inodes, and nothing otherwise; it
//! decodes as a plain directory (the owner's files its own again) listed
//! as detached ([`Tables::detached`]) until the kernel attaches a volume
//! to it. Descriptions opened through a live view come back revoked: they
//! fail with `EIO`. Those on a volume on disk do too, until it is attached
//! again at their mount point.
//!
//! Links (format version 23, design D2 of `add-images`): kind 7 is a link,
//! the length of its target (`u16`) and the target. The byte that says whose
//! a live mount point's volume is ([`owner_byte`]) says too whether another
//! cell ever could write in it: links there may be that cell's.

use super::*;

/// Why encoded file system bytes are refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    /// The bytes end early or have bytes left over.
    Truncated,
    /// A field is out of range or inconsistent with another.
    Corrupt,
}

use io::Object;
use view::{Detached, Mount, Reopen, Views};

pub(crate) struct Reader<'a>(pub(crate) &'a [u8]);

impl Reader<'_> {
    fn take(&mut self, n: usize) -> core::result::Result<&[u8], DecodeError> {
        if self.0.len() < n {
            return Err(DecodeError::Truncated);
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }
    fn u8(&mut self) -> core::result::Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }
    fn flag(&mut self) -> core::result::Result<bool, DecodeError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DecodeError::Corrupt),
        }
    }
    fn u16(&mut self) -> core::result::Result<u16, DecodeError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> core::result::Result<u32, DecodeError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> core::result::Result<u64, DecodeError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn reopen(&mut self, desc: Option<u32>) -> core::result::Result<Reopen, DecodeError> {
        Ok(Reopen {
            desc,
            at: self.u32()?,
            ino: self.u32()?,
            made: self.u64()?,
        })
    }
    /// A slot count, bounded by the bytes left (each slot takes at least one).
    fn count(&mut self) -> core::result::Result<usize, DecodeError> {
        let n = self.u32()? as usize;
        if n > self.0.len() {
            return Err(DecodeError::Truncated);
        }
        Ok(n)
    }
}

impl Fs {
    /// Decodes a file system encoded by [`Tables::encode`]; `bytes` must
    /// hold exactly one. Refuses anything that would break an invariant.
    pub fn decode(bytes: &[u8]) -> core::result::Result<Self, DecodeError> {
        let tables = Tables::decode(bytes)?;
        if tables.consistent() {
            Ok(Fs::of(tables))
        } else {
            Err(DecodeError::Corrupt)
        }
    }

    /// Whether `bytes`, an encoding of format version 22 or before, hold
    /// what those did not: a link, or the mark of a directory another cell
    /// could write in. The rest is left to [`decode`](Self::decode).
    pub fn since_links(bytes: &[u8]) -> bool {
        let mut r = Reader(bytes);
        let Some(n) = r.u32().and_then(|_| r.count()).ok() else {
            return false;
        };
        (0..n).any(|_| {
            let was = r.0;
            // Past the present byte, its kind; a mount point's last byte says
            // whose it is.
            skip_inode(&mut r, &mut 0).is_ok()
                && match was[..was.len() - r.0.len()] {
                    [1, 7, ..] => true,
                    [1, 6, .., owner] => owner > 1,
                    _ => false,
                }
        })
    }

    /// The bytes decoding `bytes` takes at most in memory: as many, and
    /// what each inode, name and block takes besides (a free slot or a hole
    /// is one byte here). One walk that allocates nothing; of a damaged
    /// table, what decoding takes before it finds the damage.
    pub fn decode_room(bytes: &[u8]) -> u64 {
        let mut r = Reader(bytes);
        let mut room = bytes.len() as u64;
        if r.u32().is_ok()
            && let Ok(n) = r.count()
        {
            room += n as u64 * SLOT_ROOM;
            if (0..n).all(|_| skip_inode(&mut r, &mut room).is_ok()) {
                // Descriptions, descriptors and objects, a bounded number
                // of each, and as much again for what objects hold.
                let rest = r.0.len() as u64;
                room += rest + rest.min(6 * FD_MAX as u64) * OPEN_ROOM;
            }
        }
        room
    }

    /// [`Fs::decode`] without the consistency check, for bytes `decode`
    /// already accepted (a validated snapshot): resuming a cell skips the
    /// second check. Bytes that were never checked may give a file system
    /// whose operations panic.
    pub fn decode_trusted(bytes: &[u8]) -> core::result::Result<Self, DecodeError> {
        Ok(Fs::of(Tables::decode_with(bytes, None)?))
    }

    /// [`Fs::decode_trusted`] sharing with `base` every inode encoded the
    /// same at the same number: a cell's files resumed from a snapshot
    /// share what they still have of the tree they started from (its
    /// `/run/rhizo` among them) instead of holding copies, as forks share
    /// them.
    pub fn decode_trusted_sharing(
        bytes: &[u8],
        base: &Base,
    ) -> core::result::Result<Self, DecodeError> {
        Ok(Fs::of(Tables::decode_with(bytes, Some(base))?))
    }
}

/// Files cells start from, their encoding read once: decoding a cell's
/// files against them shares what the cell kept of them
/// ([`Fs::decode_trusted_sharing`]).
#[derive(Debug, Clone)]
pub struct Base {
    fs: Fs,
    bytes: Vec<u8>,
    /// Where each slot of the inode table of `bytes` ends.
    slots: Vec<usize>,
}

/// Where the inode table of an encoding starts: after `cwd` and its count.
const TABLE: usize = 8;

impl Base {
    pub fn new(fs: Fs) -> Self {
        let mut bytes = Vec::new();
        fs.encode(&mut bytes);
        let mut slots = Vec::new();
        let mut r = Reader(&bytes);
        if r.u32().is_ok()
            && let Ok(n) = r.count()
        {
            for _ in 0..n {
                if skip_inode(&mut r, &mut 0).is_err() {
                    break;
                }
                slots.push(bytes.len() - r.0.len());
            }
        }
        Self { fs, bytes, slots }
    }

    /// A copy of the files, which the base itself never changes: it needs no
    /// mark that copies were made.
    #[inline]
    pub fn files(&self) -> Fs {
        Fs::copy_of(&self.fs.tables)
    }

    /// Their encoding.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The encoding of inode slot `i`, if the base has it.
    fn slot(&self, i: usize) -> Option<&[u8]> {
        let start = match i {
            0 => TABLE,
            _ => *self.slots.get(i - 1)?,
        };
        self.bytes.get(start..*self.slots.get(i)?)
    }

    /// Inode slot `i` shared, if `mine` starts with its encoding (a slot's
    /// encoding delimits itself: the same bytes, the same slot), with that
    /// encoding's length.
    fn same(&self, i: usize, mine: &[u8]) -> Option<(usize, Option<Arc<Inode>>)> {
        let theirs = self.slot(i)?;
        if !mine.starts_with(theirs) {
            return None;
        }
        match (theirs.first(), self.fs.inodes.get(i)) {
            (Some(0), _) => Some((theirs.len(), None)),
            (Some(_), Some(Some(inode))) => Some((theirs.len(), Some(inode.clone()))),
            _ => None,
        }
    }
}

/// What decoding takes besides the encoded bytes, each on the high side
/// ([`Fs::decode_room`]): a slot of the inode table, with what checking the
/// tree keeps for it; an inode; a directory's first names, and its mount
/// point; a block's reference count; and a slot of the descriptions,
/// descriptors or objects, with its object.
const SLOT_ROOM: u64 = 32;
const INODE_ROOM: u64 = 128;
const DIR_ROOM: u64 = 512;
const BLOCK_ROOM: u64 = 32;
const OPEN_ROOM: u64 = 64;

/// Moves `r` past one slot of the inode table, present or not, allocating
/// nothing; adds to `room` what decoding it takes besides its bytes and its
/// slot ([`Fs::decode_room`]).
pub(crate) fn skip_inode(r: &mut Reader, room: &mut u64) -> core::result::Result<(), DecodeError> {
    if !r.flag()? {
        return Ok(());
    }
    let kind = r.u8()?;
    r.u32()?; // links
    *room += INODE_ROOM;
    match kind {
        0 | 4..=6 => {
            r.u32()?; // parent
            *room += DIR_ROOM;
            for _ in 0..r.count()? {
                let len = r.u16()? as usize;
                r.take(len + 4)?;
                *room += NAME_COST;
            }
            if kind == 6 {
                r.take(2)?; // write, owner
            }
        }
        1 => {
            r.u64()?; // size
            let count = r.count()?;
            *room += count as u64 * SLOT_COST;
            for _ in 0..count {
                if r.flag()? {
                    r.take(BLOCK)?;
                    *room += BLOCK_ROOM;
                }
            }
        }
        2 => {
            r.u64()?;
        }
        3 => {
            if r.u8()? == 0 {
                r.u32()?;
            }
        }
        7 => {
            let len = r.u16()? as usize;
            r.take(len)?;
        }
        _ => return Err(DecodeError::Corrupt),
    }
    Ok(())
}

/// Where an encoding goes: bytes, or only their count
/// ([`Tables::encoded_len`]): one encoder for both.
trait Sink {
    fn push(&mut self, byte: u8);
    fn extend_from_slice(&mut self, bytes: &[u8]);
}

impl Sink for Vec<u8> {
    fn push(&mut self, byte: u8) {
        Vec::push(self, byte);
    }
    fn extend_from_slice(&mut self, bytes: &[u8]) {
        Vec::extend_from_slice(self, bytes);
    }
}

/// Counts the bytes an encoding writes.
struct Count(usize);

impl Sink for Count {
    fn push(&mut self, _: u8) {
        self.0 += 1;
    }
    fn extend_from_slice(&mut self, bytes: &[u8]) {
        self.0 += bytes.len();
    }
}

/// Whose the volume of a live mount point is (format version 23): 0 for
/// another's, 1 for the cell's own, 2 for its own where another cell ever
/// could write.
fn owner_byte(owner: bool, written: bool) -> u8 {
    match (owner, written) {
        (false, _) => 0,
        (true, false) => 1,
        (true, true) => 2,
    }
}

/// Appends a directory's entries, each child numbered by `number`.
fn encode_entries<'a>(
    out: &mut impl Sink,
    entries: impl Iterator<Item = (&'a Arc<[u8]>, &'a Ino)> + Clone,
    number: &dyn Fn(Ino) -> Ino,
) {
    out.extend_from_slice(&(entries.clone().count() as u32).to_le_bytes());
    for (name, &ino) in entries {
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(&number(ino).to_le_bytes());
    }
}

/// Appends an inode other than a directory: its kind, links and contents.
fn encode_node(out: &mut impl Sink, links: u32, node: &Node) {
    match node {
        Node::Dir { .. } => unreachable!("directories are encoded with their entries"),
        Node::Stored(_) => unreachable!("no cell owns a volume on disk"),
        Node::Device(_) => unreachable!("/dev is in no table"),
        Node::Link(target) => {
            out.push(7);
            out.extend_from_slice(&links.to_le_bytes());
            out.extend_from_slice(&(target.len() as u16).to_le_bytes());
            out.extend_from_slice(target);
        }
        Node::Kept(kept) => {
            out.push(3);
            out.extend_from_slice(&links.to_le_bytes());
            match kept {
                Kept::Socket(h) => {
                    out.push(0);
                    out.extend_from_slice(&h.to_le_bytes());
                }
                Kept::Inbox => out.push(1),
                Kept::Generation => out.push(2),
                Kept::Grant(_) => unreachable!("grants are left out"),
            }
        }
        Node::Socket(name) => {
            out.push(2);
            out.extend_from_slice(&links.to_le_bytes());
            out.extend_from_slice(&name.to_le_bytes());
        }
        Node::File(file) => {
            out.push(1);
            out.extend_from_slice(&links.to_le_bytes());
            out.extend_from_slice(&file.size.to_le_bytes());
            out.extend_from_slice(&(file.blocks.len() as u32).to_le_bytes());
            for block in &file.blocks {
                match block {
                    Some(data) => {
                        out.push(1);
                        out.extend_from_slice(&data[..]);
                    }
                    None => out.push(0),
                }
            }
        }
    }
}

/// A volume a cell owns, as encoded: its mount point, its inodes and the
/// number its first inode after the root takes.
type Owned = (Ino, Vec<Option<Arc<Inode>>>, Ino);

/// Appends where something is open on a volume on disk.
fn encode_reopen(out: &mut impl Sink, r: &Reopen) {
    out.extend_from_slice(&r.at.to_le_bytes());
    out.extend_from_slice(&r.ino.to_le_bytes());
    out.extend_from_slice(&r.made.to_le_bytes());
}

impl Tables {
    /// What is open on a volume on disk: through live view slot `slot`, or
    /// before the snapshot these files are decoded from, as `desc`.
    fn reopened(&self, slot: Option<u32>, desc: Option<u32>) -> Option<Reopen> {
        let views = self.views()?;
        let Some(file) = slot.and_then(|s| views.file(s)) else {
            return views.reopen.iter().find(|r| r.desc == desc).copied();
        };
        let (ino, made) = file.node()?;
        let at = views.mount(file.mount()).at;
        Some(Reopen {
            desc,
            at,
            ino,
            made,
        })
    }

    /// Appends the encoding of this file system to `out`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        self.encode_to(out);
    }

    /// The length of [`encode`](Self::encode)'s bytes, so that a snapshot
    /// is allocated once, with room for them, before they are written. A
    /// volume the cell owns may change before they are: the bytes written
    /// then tell their own length.
    pub fn encoded_len(&self) -> usize {
        let mut count = Count(0);
        self.encode_to(&mut count);
        count.0
    }

    /// Hands `f` the files among the inodes, as the encoding has them, and
    /// the account that counts them in their tables, if any.
    pub(crate) fn encoded_files(&self, f: &mut dyn FnMut(&File, Option<Account>)) {
        for (i, slot) in self.inodes.iter().enumerate() {
            if let Some(inode) = slot
                && let Node::File(file) = &inode.node
                && !self.left_out(i as Ino, inode)
            {
                f(file, Some(self.account));
            }
        }
        let mounts = self.views().map_or(&[][..], |v| &v.mounts).iter();
        let mut owned: Vec<_> = (mounts.flatten())
            .filter_map(|m| Some((m.at, m.live.as_ref().filter(|l| l.owner)?)))
            .collect();
        owned.sort_by_key(|o| o.0);
        for (_, live) in owned {
            let counts = live.volume.counts();
            live.volume.read(|t| {
                let account = counts.then_some(t.account);
                for inode in t.inodes[1..].iter().flatten().filter(|i| i.links > 0) {
                    if let Node::File(file) = &inode.node {
                        f(file, account);
                    }
                }
            });
        }
    }

    /// Whether the encoding has not `inode`, numbered `i`: a grant's entry,
    /// or the program's file once it has no name, unless it is open. Nothing
    /// in the bytes would refer to it (module `program`).
    fn left_out(&self, i: Ino, inode: &Inode) -> bool {
        matches!(inode.node, Node::Kept(Kept::Grant(_))) || inode.links == 0 && !self.has_open(i)
    }

    fn encode_to(&self, out: &mut impl Sink) {
        // The trees of the volumes this cell owns, each taken whole under
        // its lock, and the number its first inode takes after the cell's.
        let mut owned: Vec<Owned> = Vec::new();
        let mut next = self.inodes.len() as Ino;
        for m in self
            .views()
            .into_iter()
            .flat_map(|v| v.mounts.iter().flatten())
        {
            if let Some(live) = m.live.as_ref().filter(|l| l.owner) {
                let tree = live.volume.read(|t| t.inodes.clone());
                let first = next;
                next += tree.len() as Ino - 1;
                owned.push((m.at, tree, first));
            }
        }
        owned.sort_by_key(|o| o.0);
        out.extend_from_slice(&self.own.cwd.to_le_bytes());
        out.extend_from_slice(&next.to_le_bytes());
        let grant = |ino: &Ino| {
            matches!(
                self.inodes[*ino as usize].as_deref(),
                Some(Inode {
                    node: Node::Kept(Kept::Grant(_)),
                    ..
                })
            )
        };
        for (i, slot) in self.inodes.iter().enumerate() {
            let slot = slot.as_deref();
            let Some(inode) = slot.filter(|inode| !self.left_out(i as Ino, inode)) else {
                out.push(0);
                continue;
            };
            out.push(1);
            let mount = self
                .views()
                .and_then(|v| v.at(i as Ino).map(|m| v.mount(m)));
            match (&inode.node, mount) {
                (Node::Dir { parent, .. }, Some(Mount { live: Some(l), .. })) => {
                    out.push(6);
                    out.extend_from_slice(&inode.links.to_le_bytes());
                    out.extend_from_slice(&parent.to_le_bytes());
                    match owned.iter().find(|o| l.owner && o.0 == i as Ino) {
                        Some((at, tree, first)) => {
                            let number = |c: Ino| if c == ROOT { *at } else { first + c - 1 };
                            let root = tree[ROOT as usize].as_deref();
                            let Some(Node::Dir { entries, .. }) = root.map(|r| &r.node) else {
                                unreachable!("a volume's root is a directory");
                            };
                            encode_entries(out, entries.iter(), &number);
                        }
                        None => out.extend_from_slice(&0u32.to_le_bytes()),
                    }
                    out.push(l.write as u8);
                    // After its tree: who made a link in it, wrote before.
                    out.push(owner_byte(l.owner, l.volume.written()));
                }
                // A volume no one attached yet: as it was decoded.
                (Node::Dir { entries, parent }, None)
                    if let Some(point) = self.detached_at(i as Ino) =>
                {
                    out.push(6);
                    out.extend_from_slice(&inode.links.to_le_bytes());
                    out.extend_from_slice(&parent.to_le_bytes());
                    encode_entries(out, entries.iter(), &|c| c);
                    out.push(point.write as u8);
                    out.push(owner_byte(point.owner, point.written));
                }
                (Node::Dir { entries, parent }, mount) => {
                    out.push(match mount {
                        Some(_) => 5,
                        None if self.rhizo == Some(i as Ino) => 4,
                        None => 0,
                    });
                    out.extend_from_slice(&inode.links.to_le_bytes());
                    out.extend_from_slice(&parent.to_le_bytes());
                    let kept = entries.iter().filter(|(_, ino)| !grant(ino));
                    encode_entries(out, kept, &|c| c);
                }
                (node, _) => encode_node(out, inode.links, node),
            }
        }
        for (at, tree, first) in &owned {
            let number = |c: Ino| if c == ROOT { *at } else { first + c - 1 };
            for slot in &tree[1..] {
                // What was unlinked in the volume and is still open there
                // has no name: descriptions through a view come back
                // revoked, so nothing would reach it.
                let Some(inode) = slot.as_deref().filter(|i| i.links > 0) else {
                    out.push(0);
                    continue;
                };
                out.push(1);
                match &inode.node {
                    Node::Dir { entries, parent } => {
                        out.push(0);
                        out.extend_from_slice(&inode.links.to_le_bytes());
                        out.extend_from_slice(&number(*parent).to_le_bytes());
                        encode_entries(out, entries.iter(), &number);
                    }
                    node => encode_node(out, inode.links, node),
                }
            }
        }
        out.extend_from_slice(&(self.descs.len() as u32).to_le_bytes());
        for (at, slot) in self.descs.iter().enumerate() {
            let Some(d) = slot else {
                out.push(0);
                continue;
            };
            out.push(1);
            let slot = match d.target {
                Target::View(slot) => Some(slot),
                _ => None,
            };
            let reopen = match d.target {
                Target::View(_) | Target::Revoked => self.reopened(slot, Some(at as u32)),
                _ => None,
            };
            let (tag, index) = match d.target {
                Target::Console => (0, None),
                Target::Inode(i) => (1, Some(i)),
                Target::Pipe(i, false) => (2, Some(i)),
                Target::Pipe(i, true) => (3, Some(i)),
                Target::Event(i) => (4, Some(i)),
                Target::Epoll(i) => (5, Some(i)),
                Target::Socket(h) => (6, Some(h)),
                Target::Handle(i) => (9, Some(i)),
                Target::View(_) | Target::Revoked if reopen.is_some() => (8, None),
                Target::View(_) | Target::Revoked => (7, None),
            };
            out.push(tag);
            if let Some(i) = index {
                out.extend_from_slice(&i.to_le_bytes());
            }
            if let Some(r) = &reopen {
                encode_reopen(out, r);
            }
            // Where a directory's reading goes on, as its entries are now.
            let offset = match (self.place(at as u32), d.target) {
                (Some(last), Target::Inode(i)) => match &self.inode(i).node {
                    Node::Dir { entries, .. } => {
                        let own = entries.keys().map(|n| &n[..]);
                        let kernel = self.kernel_names(i).iter().map(|n| n.0);
                        2 + own.chain(kernel).filter(|n| *n <= last).count() as u64
                    }
                    _ => d.offset,
                },
                _ => d.offset,
            };
            out.extend_from_slice(&offset.to_le_bytes());
            out.extend_from_slice(&d.flags.to_le_bytes());
            out.extend_from_slice(&d.refs.to_le_bytes());
        }
        out.extend_from_slice(&(self.own.fds.len() as u32).to_le_bytes());
        for slot in &self.own.fds {
            match slot {
                Some((desc, cloexec)) => {
                    out.push(1);
                    out.extend_from_slice(&desc.to_le_bytes());
                    out.push(*cloexec as u8);
                }
                None => out.push(0),
            }
        }
        out.extend_from_slice(&(self.objects.len() as u32).to_le_bytes());
        for slot in &self.objects {
            let Some(object) = slot.as_deref() else {
                out.push(0);
                continue;
            };
            out.push(1);
            match object {
                Object::Pipe {
                    data,
                    readers,
                    writers,
                } => {
                    out.push(0);
                    out.extend_from_slice(&readers.to_le_bytes());
                    out.extend_from_slice(&writers.to_le_bytes());
                    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                    let (a, b) = data.as_slices();
                    out.extend_from_slice(a);
                    out.extend_from_slice(b);
                }
                Object::Event { count, semaphore } => {
                    out.push(1);
                    out.extend_from_slice(&count.to_le_bytes());
                    out.push(*semaphore as u8);
                }
                Object::Epoll(list) => {
                    out.push(2);
                    out.extend_from_slice(&(list.len() as u32).to_le_bytes());
                    for e in list {
                        out.extend_from_slice(&e.fd().to_le_bytes());
                        out.extend_from_slice(&e.events.to_le_bytes());
                        out.extend_from_slice(&e.data.to_le_bytes());
                    }
                }
                Object::Handle(label) => {
                    // A handle's label: at most 64 bytes.
                    out.extend_from_slice(&[3, label.len() as u8]);
                    out.extend_from_slice(label);
                }
            }
        }
        out.extend_from_slice(&self.input.unwrap_or(u32::MAX).to_le_bytes());
        if let Some(r) = self.reopened(self.own.view_cwd, None) {
            encode_reopen(out, &r);
        }
    }

    fn decode(bytes: &[u8]) -> core::result::Result<Self, DecodeError> {
        Self::decode_with(bytes, None)
    }

    /// [`decode`](Self::decode), taking from `base` (shared) each inode
    /// its encoding has the same at the same number.
    fn decode_with(bytes: &[u8], base: Option<&Base>) -> core::result::Result<Self, DecodeError> {
        let mut r = Reader(bytes);
        let cwd = r.u32()?;
        let count = r.count()?;
        let mut inodes = Vec::with_capacity(count);
        let mut rhizo = None;
        let (mut kept_sockets, mut targets) = (0, 0);
        let account = Account::new();
        // Snapshot view roots and live mount points (version 13).
        let mut views = Views::default();
        // The whole inode table as the base's (its count included): shared
        // at once, with what it counts.
        let whole = base.filter(|b| {
            let end = b.slots.last().copied().unwrap_or(0);
            end > TABLE
                && b.slots.len() == b.fs.inodes.len()
                && bytes.get(4..end) == b.bytes.get(4..end)
        });
        if let Some(b) = whole {
            inodes.extend(b.fs.inodes.iter().cloned());
            (rhizo, kept_sockets, targets) = (b.fs.rhizo, b.fs.kept_sockets, b.fs.targets);
            r.0 = &bytes[b.slots.last().copied().unwrap_or(TABLE)..];
        }
        for i in (0..count).filter(|_| whole.is_none()) {
            if let Some(b) = base
                && let Some((len, shared)) = b.same(i, r.0)
            {
                // Its kind (after the present byte): the directory
                // `/run/rhizo`.
                if r.0.get(1) == Some(&4) && len > 1 {
                    if rhizo.is_some() {
                        return Err(DecodeError::Corrupt);
                    }
                    rhizo = Some(i as Ino);
                }
                r.0 = &r.0[len..];
                if shared
                    .as_ref()
                    .is_some_and(|s| matches!(s.node, Node::Kept(Kept::Socket(_))))
                {
                    kept_sockets += 1;
                }
                targets += shared.as_ref().map_or(0, |s| links::target_of(&s.node));
                inodes.push(shared);
                continue;
            }
            if !r.flag()? {
                inodes.push(None);
                continue;
            }
            let kind = r.u8()?;
            let links = r.u32()?;
            let node = match kind {
                4 if rhizo.is_some() => return Err(DecodeError::Corrupt),
                5 | 6 if i as Ino == ROOT => return Err(DecodeError::Corrupt),
                0 | 4..=6 => {
                    if kind == 4 {
                        rhizo = Some(i as Ino);
                    }
                    let parent = r.u32()?;
                    let mut entries = BTreeMap::new();
                    for _ in 0..r.count()? {
                        let len = r.u16()? as usize;
                        let name = r.take(len)?;
                        let bad = name.is_empty()
                            || len > NAME_MAX
                            || name.contains(&b'/')
                            || name.contains(&0)
                            || name == b"."
                            || name == b"..";
                        if bad {
                            return Err(DecodeError::Corrupt);
                        }
                        let name = name.into();
                        if entries.insert(name, r.u32()?).is_some() {
                            return Err(DecodeError::Corrupt);
                        }
                    }
                    if kind == 5 {
                        views.mounts.push(Some(Mount {
                            at: i as Ino,
                            live: None,
                        }));
                    }
                    if kind == 6 {
                        let write = r.flag()?;
                        let (owner, written) = match r.u8()? {
                            of @ 0..=2 => (of > 0, of == 2),
                            _ => return Err(DecodeError::Corrupt),
                        };
                        // Another's volume: an empty mount point.
                        if !owner && !entries.is_empty() {
                            return Err(DecodeError::Corrupt);
                        }
                        views.detached.push(Detached {
                            at: i as Ino,
                            write,
                            owner,
                            written,
                        });
                    }
                    Node::Dir { entries, parent }
                }
                1 => {
                    let size = r.u64()?;
                    let count = r.count()?;
                    if size > DATA_MAX || count as u64 > size.div_ceil(BLOCK as u64) {
                        return Err(DecodeError::Corrupt);
                    }
                    // No more than `decode_room` counts for the list.
                    let mut blocks = Vec::with_capacity(count);
                    for _ in 0..count {
                        blocks.push(if r.flag()? {
                            let data: &Block = r.take(BLOCK)?.try_into().unwrap();
                            Some(Content::new(*data, account))
                        } else {
                            None
                        });
                    }
                    let mut file = File {
                        size,
                        blocks,
                        by: account,
                        public: false,
                    };
                    let len = file.blocks.len();
                    file.cut(len, account); // an older one may end in holes
                    Node::File(file)
                }
                2 => Node::Socket(r.u64()?),
                3 => Node::Kept(match r.u8()? {
                    0 => Kept::Socket(r.u32()?),
                    1 => Kept::Inbox,
                    2 => Kept::Generation,
                    _ => return Err(DecodeError::Corrupt),
                }),
                7 => {
                    let len = r.u16()? as usize;
                    let target = r.take(len)?;
                    if !(1..=TARGET_MAX).contains(&len) || target.contains(&0) {
                        return Err(DecodeError::Corrupt);
                    }
                    targets += len as u64;
                    Node::Link(target.into())
                }
                _ => return Err(DecodeError::Corrupt),
            };
            if let Node::Kept(Kept::Socket(_)) = node {
                kept_sockets += 1;
            }
            inodes.push(Some(Arc::new(Inode { links, node })));
        }
        // Checked before anything is allocated: a slot takes more memory
        // than its byte. Freed slots are used again, so there are never many
        // more than descriptors.
        let slots = |n: usize| match n <= 2 * FD_MAX {
            true => Ok(n),
            false => Err(DecodeError::Corrupt),
        };
        let count = slots(r.count()?)?;
        let mut descs = Vec::with_capacity(count);
        for _ in 0..count {
            if !r.flag()? {
                descs.push(None);
                continue;
            }
            let target = match r.u8()? {
                0 => Target::Console,
                1 => Target::Inode(r.u32()?),
                2 => Target::Pipe(r.u32()?, false),
                3 => Target::Pipe(r.u32()?, true),
                4 => Target::Event(r.u32()?),
                5 => Target::Epoll(r.u32()?),
                6 => Target::Socket(r.u32()?),
                7 => Target::Revoked,
                8 => {
                    let desc = Some(descs.len() as u32);
                    views.reopen.push(r.reopen(desc)?);
                    Target::Revoked
                }
                9 => Target::Handle(r.u32()?),
                _ => return Err(DecodeError::Corrupt),
            };
            descs.push(Some(Desc {
                target,
                offset: r.u64()?,
                // A place is no open file, and no snapshot has one.
                flags: match r.u32()? {
                    flags if flags & PLACE == 0 => flags,
                    _ => return Err(DecodeError::Corrupt),
                },
                refs: r.u32()?,
            }));
        }
        let count = slots(r.count()?)?;
        let mut fds = Vec::with_capacity(count);
        for _ in 0..count {
            fds.push(if r.flag()? {
                Some((r.u32()?, r.flag()?))
            } else {
                None
            });
        }
        let count = slots(r.count()?)?;
        let mut objects = Vec::with_capacity(count);
        for _ in 0..count {
            if !r.flag()? {
                objects.push(None);
                continue;
            }
            let object = match r.u8()? {
                0 => {
                    let (readers, writers) = (r.u32()?, r.u32()?);
                    let len = r.u32()? as usize;
                    if len > io::PIPE_CAP {
                        return Err(DecodeError::Corrupt);
                    }
                    let data = r.take(len)?.iter().copied().collect();
                    Object::Pipe {
                        data,
                        readers,
                        writers,
                    }
                }
                1 => Object::Event {
                    count: r.u64()?,
                    semaphore: r.flag()?,
                },
                2 => {
                    // One interest for each descriptor at most.
                    let count = r.count()?;
                    if count > FD_MAX {
                        return Err(DecodeError::Corrupt);
                    }
                    let mut list = Vec::with_capacity(count);
                    for _ in 0..count {
                        // A closed descriptor is in no list.
                        let fd = r.u32()?;
                        let open = fds.get(fd as usize).copied().flatten();
                        let (desc, _) = open.ok_or(DecodeError::Corrupt)?;
                        if desc as usize >= descs.len() {
                            return Err(DecodeError::Corrupt);
                        }
                        list.push(Interest::new(fd, desc, r.u32()?, r.u64()?));
                    }
                    Object::Epoll(list)
                }
                3 => {
                    let len = r.u8()? as usize;
                    Object::Handle(r.take(len)?.to_vec())
                }
                _ => return Err(DecodeError::Corrupt),
            };
            objects.push(Some(Arc::new(object)));
        }
        let input = Some(r.u32()?).filter(|&i| i != u32::MAX);
        if !r.0.is_empty() {
            views.reopen.push(r.reopen(None)?);
        }
        if !r.0.is_empty() {
            return Err(DecodeError::Truncated);
        }
        let (held, names) = match whole {
            Some(b) => {
                let (blocks, holes) = (b.fs.used, b.fs.holes);
                let apart = blocks;
                (
                    Sum {
                        blocks,
                        holes,
                        apart,
                    },
                    b.fs.names,
                )
            }
            None => (
                File::held_among(inodes.iter().flatten(), account),
                inodes
                    .iter()
                    .flatten()
                    .map(|i| match &i.node {
                        Node::Dir { entries, .. } => {
                            entries.keys().map(|n| NAME_COST + n.len() as u64).sum()
                        }
                        _ => 0,
                    })
                    .sum(),
            ),
        };
        let socket_descs = descs
            .iter()
            .flatten()
            .filter(|d| matches!(d.target, Target::Socket(_)))
            .count() as u32;
        let pipes = objects
            .iter()
            .flatten()
            .filter(|o| matches!(***o, Object::Pipe { .. }))
            .count() as u32;
        let interests = objects
            .iter()
            .flatten()
            .map(|o| match &**o {
                Object::Epoll(list) => list.len() as u64,
                _ => 0,
            })
            .sum();
        Ok(Tables {
            inodes,
            full: 0,
            descs,
            own: Own {
                fds,
                fd_limit: FD_MAX as u32,
                cwd,
                view_cwd: None,
                program: None,
                crew: 0,
                others: false,
            },
            used: held.blocks,
            holes: held.holes,
            account,
            apart: held.apart,
            gaps: 0,
            kept: 0,
            copied: 0,
            names,
            socket_descs,
            pipes,
            interests,
            objects,
            released: Vec::new(),
            socket_limit: crate::SOCKETS_DEFAULT,
            input,
            rhizo,
            dropped: Vec::new(),
            kept_sockets,
            opened: None,
            views: (!views.mounts.is_empty() || !views.detached.is_empty())
                .then(|| Box::new(views)),

            places: Vec::new(),
            place_bytes: 0,
            locks: Vec::new(),
            changes: 0,
            targets,
            shares: false,
            owed: 0,
            own_bytes: 0,
            room: u64::MAX,
            copies: Default::default(),
            sharing: Vec::new(),
            inherited: None,
        })
    }

    /// The names inode `ino` has (0 for a free slot).
    fn links(&self, ino: Ino) -> u32 {
        let slot = self.inodes.get(ino as usize);
        slot.and_then(Option::as_deref).map_or(0, |i| i.links)
    }

    /// Whether the tables satisfy every invariant the operations rely on.
    fn consistent(&self) -> bool {
        let is_dir = |ino: Ino| {
            matches!(
                self.inodes.get(ino as usize),
                Some(Some(i)) if matches!(i.node, Node::Dir { .. })
            )
        };
        if !is_dir(ROOT)
            || !(is_dir(self.own.cwd) || self.own.cwd == dev::DEV)
            || self.rhizo == Some(ROOT)
            // Neither goes while it is one of these.
            || (self.own.cwd != dev::DEV && self.links(self.own.cwd) != 1)
            || self.rhizo.is_some_and(|r| self.links(r) != 1)
            || self.own.fds.len() > FD_MAX
            || self.used > DATA_MAX / BLOCK as u64
        {
            return false;
        }
        // Names: each inode other than the root has as many as its link
        // count, at most one (checked below), a directory's in its parent.
        let mut names = vec![0u32; self.inodes.len()];
        for (ino, slot) in self.inodes.iter().enumerate() {
            let Some(Node::Dir { entries, parent }) = slot.as_deref().map(|i| &i.node) else {
                continue;
            };
            if !is_dir(*parent) {
                return false;
            }
            for &child in entries.values() {
                let Some(Some(c)) = self.inodes.get(child as usize) else {
                    return false;
                };
                // Only the kernel's directories hold its entries.
                if matches!(c.node, Node::Kept(_)) && !self.kept_dir(ino as Ino) {
                    return false;
                }
                if let Node::Dir { parent, .. } = c.node
                    && parent != ino as Ino
                {
                    return false;
                }
                names[child as usize] += 1;
            }
        }
        let mut open = vec![false; self.inodes.len()];
        let mut ends = vec![[0u32; 2]; self.objects.len()];
        let mut refs = vec![0u32; self.descs.len()];
        for &(d, _) in self.own.fds.iter().flatten() {
            match refs.get_mut(d as usize) {
                Some(r) if self.descs[d as usize].is_some() => *r += 1,
                _ => return false,
            }
        }
        for (d, slot) in self.descs.iter().enumerate() {
            let Some(desc) = slot else { continue };
            if desc.refs == 0 || desc.refs != refs[d] {
                return false;
            }
            match desc.target {
                Target::Inode(ino) if dev::inode(ino).is_some() => {}
                Target::Inode(ino) => match self.inodes.get(ino as usize) {
                    Some(Some(i)) => {
                        match i.node {
                            Node::Socket(_) | Node::Kept(_) => return false,
                            Node::Link(_) if desc.flags & O_PATH_FLAG == 0 => return false,
                            _ => {}
                        }
                        open[ino as usize] = true;
                    }
                    _ => return false,
                },
                Target::Pipe(i, write) => match ends.get_mut(i as usize) {
                    Some(e) => e[write as usize] += 1,
                    None => return false,
                },
                Target::Event(i) | Target::Epoll(i) | Target::Handle(i) => {
                    match ends.get_mut(i as usize) {
                        Some(e) => e[0] += 1,
                        None => return false,
                    }
                }
                Target::Console | Target::Socket(_) | Target::View(_) | Target::Revoked => {}
            }
            let kind_ok = match (desc.target, self.objects.get(desc_object(desc.target))) {
                (Target::Pipe(..), Some(Some(o))) => matches!(**o, Object::Pipe { .. }),
                (Target::Event(_), Some(Some(o))) => matches!(**o, Object::Event { .. }),
                (Target::Epoll(_), Some(Some(o))) => matches!(**o, Object::Epoll(_)),
                (Target::Handle(_), Some(Some(o))) => {
                    matches!(**o, Object::Handle(_)) && desc.flags == O_PATH_FLAG
                }
                (Target::Pipe(..) | Target::Event(_) | Target::Epoll(_) | Target::Handle(_), _) => {
                    false
                }
                _ => true,
            };
            if !kind_ok {
                return false;
            }
        }
        if !self.check_flocks() {
            return false;
        }
        // The host's input is a pipe, its one write end outside the
        // descriptions.
        if let Some(i) = self.input {
            match ends.get_mut(i as usize) {
                Some(e) => e[1] += 1,
                None => return false,
            }
            if !matches!(
                self.objects[i as usize].as_deref(),
                Some(Object::Pipe { .. })
            ) {
                return false;
            }
        }
        // Each object is held by its descriptions (and the host), and only
        // by them.
        for (i, slot) in self.objects.iter().enumerate() {
            let held = ends[i];
            let ok = match slot.as_deref() {
                None => held == [0, 0],
                Some(Object::Pipe {
                    data,
                    readers,
                    writers,
                }) => {
                    [*readers, *writers] == held
                        && readers + writers > 0
                        && data.len() <= io::PIPE_CAP
                }
                Some(Object::Event { count, .. }) => held == [1, 0] && *count < u64::MAX,
                Some(Object::Handle(label)) => held == [1, 0] && is_label(label),
                Some(Object::Epoll(list)) => {
                    held == [1, 0]
                        && list
                            .iter()
                            .enumerate()
                            .all(|(n, e)| list[..n].iter().all(|o| o.fd() != e.fd()))
                }
            };
            if !ok {
                return false;
            }
        }
        // Every inode is reachable by name or held open; a name count matches.
        for (ino, slot) in self.inodes.iter().enumerate() {
            let Some(inode) = slot else { continue };
            let root = ino as Ino == ROOT;
            let expected = if root { 0 } else { inode.links };
            let links_ok = match &inode.node {
                // The root is its own parent, and so is a removed directory
                // still open, which holds nothing.
                Node::Dir { parent, .. } if root => inode.links == 1 && *parent == ROOT,
                Node::Dir { entries, parent } => match inode.links {
                    0 => *parent == ino as Ino && entries.is_empty(),
                    n => n == 1,
                },
                Node::Device(_) => false,
                Node::File(_)
                | Node::Stored(_)
                | Node::Socket(_)
                | Node::Link(_)
                | Node::Kept(_) => !root && inode.links <= 1,
            };
            if names[ino] != expected || !links_ok || (names[ino] == 0 && !root && !open[ino]) {
                return false;
            }
        }
        // Views (version 13): a mount or detached point is a directory
        // outside `/run/rhizo`, and none is under another.
        let mut point = vec![false; self.inodes.len()];
        let mut points = 0;
        if let Some(views) = self.views() {
            let mounts = views.mounts.iter().flatten().map(|m| m.at);
            for p in mounts.chain(views.detached.iter().map(|d| d.at)) {
                if !is_dir(p) || p == ROOT {
                    return false;
                }
                point[p as usize] = true;
                points += 1;
            }
        }
        // The directory tree has no cycles: walking down from the root,
        // where each directory is met once (it has one name), meets every
        // one that has a name. Each with whether a point or `/run/rhizo` is
        // above it.
        let mut met = vec![(ROOT, false)];
        let mut next = 0;
        while let Some(&(at, below)) = met.get(next) {
            next += 1;
            if point[at as usize] {
                if below {
                    return false;
                }
                points -= 1;
            }
            let below = below || point[at as usize] || self.rhizo == Some(at);
            if let Some(Node::Dir { entries, .. }) =
                self.inodes[at as usize].as_deref().map(|i| &i.node)
            {
                met.extend(
                    entries
                        .values()
                        .filter(|&&c| is_dir(c))
                        .map(|&c| (c, below)),
                );
            }
        }
        if let Some(views) = self.views()
            // The working directory is in the volume mounted there.
            && !views
                .reopen
                .iter()
                .all(|r| self.is_received(r.at) && (r.desc.is_some() || r.at == self.own.cwd))
        {
            return false;
        }
        let named = (0..names.len()).filter(|&i| names[i] == 1 && is_dir(i as Ino));
        if met.len() != named.count() + 1 || points != 0 {
            return false;
        }
        // No point is `/run/rhizo` or above it (the walk up ends: no
        // cycles).
        let mut at = self.rhizo.unwrap_or(ROOT);
        while !point[at as usize]
            && let Node::Dir { parent, .. } = &self.inode(at).node
            && *parent != at
        {
            at = *parent;
        }
        !point[at as usize]
    }
}

/// Whether `b` can label a handle (`rhizo_cap::Label`'s rule).
fn is_label(b: &[u8]) -> bool {
    (1..=64).contains(&b.len())
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(c))
}

/// The object a description refers to (an out-of-range index for other
/// targets).
fn desc_object(target: Target) -> usize {
    match target {
        Target::Pipe(i, _) | Target::Event(i) | Target::Epoll(i) | Target::Handle(i) => i as usize,
        _ => usize::MAX,
    }
}

#[cfg(test)]
#[path = "codec_tests.rs"]
mod tests;
