//! What a volume store holds on disk (design D2 of `add-volumes`), and its
//! checked decoding (D11).
//!
//! Everything is little endian and in blocks of [`BLOCK`] bytes, each with
//! a CRC-32C, at its start or in what refers to it. A CRC tells a write cut
//! by a power loss, never a forged block, so every value is checked as well.
//!
//! The disk writes a sector of 512 bytes whole or not at all; a block may
//! be left with some sectors old and some new. All that a header says is in
//! its first sector, the rest being zero, so a power loss leaves the old
//! header or the new one: one that is neither is damage, and refused rather
//! than taking the other, which would undo what was acknowledged.
//!
//! **Store**: blocks 0 and 1 are the headers of two slots of the volume
//! [`Table`], blocks 2 and 3 their entries. A table is written to the slot
//! that does not count: its entries, a flush, then its header with their
//! CRC, a flush. So the entries of the newer header are whole unless
//! damaged, and those of the older one may be a write that was cut.
//!
//! **Region of a volume** ([`Shape`]): two [`header`] slots, two logs, the
//! data. The header of generation `g` is in slot `g % 2` and says that log
//! `g % 2` holds the volume.
//!
//! **Log**: records of commits, each a run of blocks: [`FRAME`] bytes
//! (`crc: u32, chain: u32, generation: u64, commit: u64, index: u32,
//! len: u16, last: u8, 0`), then `len` bytes of whole [`Change`]s. `chain`
//! is the CRC of the block before in this log (0 at its start), so a block
//! counts only after exactly the blocks it was written after, never beside
//! what an earlier use of the log left there. The CRC is combined with the
//! volume's identity, so nor do those a removed volume left in the same
//! place. The first record is the whole tree, the later ones what each
//! commit changed.

use crate::{BLOCK, Block, NAME_MAX};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

/// CRC-32C of its argument (the CPU's instruction where there is one).
pub type Checksum = fn(&[u8]) -> u32;
/// Identity of a store or a volume: 16 random bytes.
pub type Id = [u8; 16];

/// Most volumes in a store.
pub const VOLUMES: usize = 32;
/// Longest volume name.
pub const VOLUME_NAME_MAX: usize = 63;
/// Most files and directories a volume may be created with.
pub const FILES_MAX: u32 = 1 << 15;
/// Smallest and largest cache of a volume, in blocks (1 MiB, 1 GiB).
pub const CACHE_MIN: u32 = 256;
pub const CACHE_MAX: u32 = 1 << 18;
/// A file block with no place on disk: it reads as zeros.
pub const HOLE: u32 = u32::MAX;
/// The root directory's number.
pub const ROOT: u32 = 0;

/// Generations and commits stay below it, so the next one always exists.
const NUMBER_MAX: u64 = 1 << 63;
const VERSION: u32 = 1;
const TABLE_MAGIC: &[u8; 8] = b"RhizoVol";
const HEADER_MAGIC: &[u8; 8] = b"RhizoTre";
/// Bytes of a table entry.
const ENTRY: usize = 1 + VOLUME_NAME_MAX + 16 + 8 + 5 * 4;
const _: () = assert!(VOLUMES * ENTRY <= BLOCK);
/// Blocks of the table, before the first region.
pub const TABLE: usize = 4;

/// Bytes before a log block's changes.
pub const FRAME: usize = 32;
const PAYLOAD: usize = BLOCK - FRAME;
/// Bytes of a run of blocks before its CRCs, and of a node's other changes
/// besides its name.
pub(crate) const RUN: usize = 1 + 4 * 4;
const NAMED: usize = 1 + 4 + 4 + 1;
const NODE: usize = (1 + 4 + 1 + 8) + (1 + 4 + 8) + NAMED;
/// The longest change that is never split between two blocks.
const CHANGE_MAX: usize = NAMED + NAME_MAX;

/// Why a store or a volume is refused. Nothing is repaired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Not a store of volumes: neither empty nor with a valid table.
    NotAStore,
    /// Written by a kernel with a later format.
    Version,
    /// A value that no kernel writes, and which.
    Corrupt(&'static str),
}

impl core::fmt::Display for Refused {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Refused::NotAStore => f.write_str("the disk holds something else")?,
            Refused::Version => f.write_str("a later version wrote it")?,
            Refused::Corrupt(what) => write!(f, "damaged: {what}")?,
        }
        f.write_str("; nothing was written")
    }
}

type Result<T> = core::result::Result<T, Refused>;

pub(super) fn check(ok: bool, what: &'static str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(Refused::Corrupt(what))
    }
}

/// Reads fields off the front of some bytes.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, rest) = self
            .0
            .split_at_checked(n)
            .ok_or(Refused::Corrupt("a record's length"))?;
        self.0 = rest;
        Ok(head)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("N bytes taken"))
    }
    fn u8(&mut self) -> Result<u8> {
        self.array().map(|[b]| b)
    }
    fn u32(&mut self) -> Result<u32> {
        self.array().map(u32::from_le_bytes)
    }
    fn u64(&mut self) -> Result<u64> {
        self.array().map(u64::from_le_bytes)
    }
}

/// Puts the CRC of a block's other bytes at its start.
fn seal(block: &mut Block, crc: Checksum) {
    let sum = crc(&block[4..]);
    block[..4].copy_from_slice(&sum.to_le_bytes());
}

/// The CRC at the start of `block`, if it is right.
fn sealed(block: &Block, crc: Checksum) -> Option<u32> {
    let sum = u32::from_le_bytes(block[..4].try_into().expect("4 bytes"));
    (crc(&block[4..]) == sum).then_some(sum)
}

/// A block of `magic`, the version, `generation` and `id`, not sealed yet,
/// and where the rest goes.
fn slot(magic: &[u8; 8], generation: u64, id: &Id) -> (Box<Block>, usize) {
    let mut b = Box::new([0; BLOCK]);
    b[4..12].copy_from_slice(magic);
    b[12..16].copy_from_slice(&VERSION.to_le_bytes());
    b[16..24].copy_from_slice(&generation.to_le_bytes());
    b[24..40].copy_from_slice(id);
    (b, 40)
}

/// A slot written by [`slot`]: its generation, its identity and a reader of
/// the rest; `None` if it is not whole or of another kind.
fn whole<'a>(
    block: &'a Block,
    magic: &[u8; 8],
    crc: Checksum,
) -> Option<Result<(u64, Id, Reader<'a>)>> {
    if sealed(block, crc).is_none() || block[4..12] != *magic {
        return None;
    }
    let mut r = Reader(&block[12..]);
    let mut fields = || {
        if r.u32()? != VERSION {
            return Err(Refused::Version);
        }
        let generation = r.u64()?;
        check(generation < NUMBER_MAX, "a slot's generation")?;
        Ok((generation, r.array()?))
    };
    let fields = fields();
    Some(fields.map(|(generation, id)| (generation, id, r)))
}

/// The newer of two whole slots, each written by its turn.
fn newer<T>(a: (u64, T), b: (u64, T)) -> Result<(u64, T)> {
    let turn = a.0.is_multiple_of(2) && a.0.abs_diff(b.0) == 1;
    check(turn, "the generations of slots 0 and 1")?;
    Ok(if a.0 > b.0 { a } else { b })
}

/// The size of a volume, or its largest ([`Entry::room`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    /// Blocks its files may span: each file counts up to its last block
    /// written, holes before it included, as its block map does.
    pub blocks: u32,
    /// Files and directories, the root included.
    pub files: u32,
    /// Blocks of its cache.
    pub cache: u32,
}

impl Shape {
    /// Whether a volume can have this shape.
    pub fn is_valid(&self) -> bool {
        self.blocks > 0
            && (1..=FILES_MAX).contains(&self.files)
            && (CACHE_MIN..=CACHE_MAX).contains(&self.cache)
            && self
                .blocks
                .checked_add(self.cache)
                .is_some_and(|n| n < HOLE)
    }

    /// Blocks of file data on disk: the cache's size more than the files
    /// may span, for the blocks two commits hold old and new.
    pub fn data(&self) -> u32 {
        self.blocks + self.cache
    }

    /// Blocks of each log: twice the largest tree of this shape, every
    /// block of it apart from the next.
    pub fn log(&self) -> u64 {
        let nodes = u64::from(self.files) * (NODE + NAME_MAX) as u64;
        let runs = u64::from(self.blocks) * RUN as u64;
        2 * blocks_for((nodes + runs) as usize)
    }

    /// First block, within the region, of log `which`.
    pub fn log_at(&self, which: u64) -> u64 {
        2 + which * self.log()
    }

    /// First block, within the region, of the data.
    pub fn data_at(&self) -> u64 {
        self.log_at(2)
    }

    /// Blocks of the volume's region.
    pub fn region(&self) -> u64 {
        self.data_at() + u64::from(self.data())
    }

    /// Bytes of kernel memory the volume takes while attached (design D5):
    /// block maps (4 bytes a block, twice while one grows, by an eighth),
    /// bitmaps of its blocks, names and records, and the cache.
    pub fn memory(&self) -> u64 {
        self.tree_memory() + u64::from(self.cache) * BLOCK as u64
    }

    /// Bytes of it besides the cache.
    fn tree_memory(&self) -> u64 {
        u64::from(self.blocks) * 9
            + u64::from(self.data()).div_ceil(64) * 8 * 2
            + u64::from(self.files) * 512
    }
}

/// A volume in the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: Vec<u8>,
    pub id: Id,
    /// First block of its region.
    pub start: u64,
    /// What its files may take, and its memory.
    pub shape: Shape,
    /// The largest shape it can ever have, with the same cache. It says
    /// where the parts of the region are, so none moves if the volume grows
    /// (design D1 of `grow-volumes`).
    pub room: Shape,
}

/// Whether a volume can have this name: letters, digits, `-`, `_` and `.`,
/// at most [`VOLUME_NAME_MAX`].
pub fn is_volume_name(name: &[u8]) -> bool {
    (1..=VOLUME_NAME_MAX).contains(&name.len())
        && name
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(b))
}

/// The volumes of a store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    /// Which write of the table this is, from 1; it is in slot
    /// `generation % 2`.
    pub generation: u64,
    pub store: Id,
    pub volumes: Vec<Entry>,
}

impl Table {
    /// The table's header, and its entries, which must be on disk first.
    pub fn encode(&self, crc: Checksum) -> [Box<Block>; 2] {
        let mut entries = Box::new([0; BLOCK]);
        for (v, out) in self.volumes.iter().zip(entries.chunks_exact_mut(ENTRY)) {
            let (name, rest) = out.split_at_mut(1 + VOLUME_NAME_MAX);
            name[0] = v.name.len() as u8;
            name[1..=v.name.len()].copy_from_slice(&v.name);
            rest[..16].copy_from_slice(&v.id);
            rest[16..24].copy_from_slice(&v.start.to_le_bytes());
            rest[24..28].copy_from_slice(&v.shape.blocks.to_le_bytes());
            rest[28..32].copy_from_slice(&v.shape.files.to_le_bytes());
            rest[32..36].copy_from_slice(&v.shape.cache.to_le_bytes());
            rest[36..40].copy_from_slice(&v.room.blocks.to_le_bytes());
            rest[40..].copy_from_slice(&v.room.files.to_le_bytes());
        }
        let (mut b, at) = slot(TABLE_MAGIC, self.generation, &self.store);
        b[at..at + 4].copy_from_slice(&(self.volumes.len() as u32).to_le_bytes());
        b[at + 4..at + 8].copy_from_slice(&crc(&entries[..]).to_le_bytes());
        seal(&mut b, crc);
        [b, entries]
    }

    /// The table of a store of `disk` blocks from its first [`TABLE`]:
    /// `None` for one never used. All of them are zero then, as they are
    /// until the first header is on disk: the first table has no entries.
    pub fn decode(blocks: [&Block; TABLE], disk: u64, crc: Checksum) -> Result<Option<Self>> {
        let is_zero = |b: &Block| b.iter().all(|&b| b == 0);
        if blocks.iter().all(|b| is_zero(b)) {
            return Ok(None);
        }
        let read = |b| whole(b, TABLE_MAGIC, crc).transpose();
        let (generation, (store, mut r)) = match [read(blocks[0])?, read(blocks[1])?] {
            [None, None] => return Err(Refused::NotAStore),
            [Some((a, x, r)), Some((b, y, s))] => newer((a, (x, r)), (b, (y, s)))?,
            // The first table of a store, alone.
            [None, Some((1, id, r))] if is_zero(blocks[0]) => (1, (id, r)),
            [None, _] => return Err(Refused::Corrupt("slot 0 of the volume table")),
            [_, None] => return Err(Refused::Corrupt("slot 1 of the volume table")),
        };
        let count = r.u32()? as usize;
        check(count <= VOLUMES, "the number of volumes")?;
        let (at, what) = match generation % 2 {
            0 => (2, "the entries in slot 0 of the volume table"),
            _ => (3, "the entries in slot 1 of the volume table"),
        };
        check(crc(&blocks[at][..]) == r.u32()?, what)?;
        let mut r = Reader(&blocks[at][..]);
        let mut volumes: Vec<Entry> = Vec::with_capacity(count);
        for _ in 0..count {
            let len = usize::from(r.u8()?);
            let name = r.take(VOLUME_NAME_MAX)?;
            let (id, start) = (r.array()?, r.u64()?);
            let shape = Shape {
                blocks: r.u32()?,
                files: r.u32()?,
                cache: r.u32()?,
            };
            let v = Entry {
                name: name.get(..len).unwrap_or(&[]).to_vec(),
                id,
                start,
                shape,
                room: Shape {
                    blocks: r.u32()?,
                    files: r.u32()?,
                    ..shape
                },
            };
            check(is_volume_name(&v.name), "a volume's name")?;
            check(v.shape.is_valid(), "a volume's size")?;
            let holds = v.room.blocks >= shape.blocks && v.room.files >= shape.files;
            check(holds && v.room.is_valid(), "a volume's room")?;
            let end = v.start.checked_add(v.room.region());
            check(
                v.start >= TABLE as u64 && end.is_some_and(|e| e <= disk),
                "a volume's region",
            )?;
            for w in &volumes {
                check(w.name != v.name && w.id != v.id, "two volumes alike")?;
                let apart =
                    v.start + v.room.region() <= w.start || w.start + w.room.region() <= v.start;
                check(apart, "two volumes in one place")?;
            }
            volumes.push(v);
        }
        Ok(Some(Self {
            generation,
            store,
            volumes,
        }))
    }
}

/// The header slot of `volume` at `generation`. Both are written when the
/// volume is created, generations 0 and 1.
pub fn header(generation: u64, volume: &Id, crc: Checksum) -> Box<Block> {
    let (mut b, _) = slot(HEADER_MAGIC, generation, volume);
    seal(&mut b, crc);
    b
}

/// The generation of `volume`, from its two header slots.
pub fn generation(slots: [&Block; 2], volume: &Id, crc: Checksum) -> Result<u64> {
    let read = |b, what| {
        let (generation, id, _) = whole(b, HEADER_MAGIC, crc).ok_or(Refused::Corrupt(what))??;
        check(id == *volume, what)?;
        Ok((generation, ()))
    };
    let (a, b) = (
        read(slots[0], "header slot 0")?,
        read(slots[1], "header slot 1")?,
    );
    newer(a, b).map(|(generation, ())| generation)
}

/// One change to a tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change<'a> {
    /// A file or directory with number `ino` exists, empty and without a
    /// name, since commit `made`.
    Make { ino: u32, dir: bool, made: u64 },
    /// `ino`, without a name (and without entries), is gone.
    Free { ino: u32 },
    /// Directory `dir` names `ino` `name`.
    Name { dir: u32, ino: u32, name: &'a [u8] },
    /// Directory `dir` no longer has `name`.
    Unname { dir: u32, name: &'a [u8] },
    /// File `ino` has `size` bytes; blocks past them are gone.
    Size { ino: u32, size: u64 },
    /// Blocks of file `ino` from `first` are at `at` in the data; `sums`
    /// holds the CRC-32C of each, 4 bytes each: this commit wrote them.
    Written {
        ino: u32,
        first: u32,
        at: u32,
        sums: &'a [u8],
    },
    /// As `Written`, `count` blocks that an earlier commit wrote.
    Held {
        ino: u32,
        first: u32,
        at: u32,
        count: u32,
    },
}

/// Most log blocks that changes of `bytes` bytes take.
pub(crate) fn blocks_for(bytes: usize) -> u64 {
    (bytes / (PAYLOAD - CHANGE_MAX)) as u64 + 1
}

impl<'a> Change<'a> {
    /// Bytes it takes in a log.
    pub(crate) fn len(&self) -> usize {
        match self {
            Change::Make { .. } => 14,
            Change::Free { .. } => 5,
            Change::Name { name, .. } => NAMED + name.len(),
            Change::Unname { name, .. } => NAMED - 4 + name.len(),
            Change::Size { .. } => 13,
            Change::Written { sums, .. } => RUN + sums.len(),
            Change::Held { .. } => RUN,
        }
    }

    fn decode(r: &mut Reader<'a>) -> Result<Self> {
        let tag = r.u8()?;
        let ino = r.u32()?;
        Ok(match tag {
            1 => {
                let dir = r.u8()?;
                check(dir <= 1, "a node's kind")?;
                Change::Make {
                    ino,
                    dir: dir == 1,
                    made: r.u64()?,
                }
            }
            2 => Change::Free { ino },
            3 => {
                let node = r.u32()?;
                let len = r.u8()?;
                Change::Name {
                    dir: ino,
                    ino: node,
                    name: r.take(len.into())?,
                }
            }
            4 => {
                let len = r.u8()?;
                Change::Unname {
                    dir: ino,
                    name: r.take(len.into())?,
                }
            }
            5 => Change::Size {
                ino,
                size: r.u64()?,
            },
            6 | 7 => {
                let (first, at, count) = (r.u32()?, r.u32()?, r.u32()?);
                if tag == 7 {
                    Change::Held {
                        ino,
                        first,
                        at,
                        count,
                    }
                } else {
                    Change::Written {
                        ino,
                        first,
                        at,
                        sums: r.take(count.saturating_mul(4) as usize)?,
                    }
                }
            }
            _ => return Err(Refused::Corrupt("a change's kind")),
        })
    }
}

/// The changes a log block's payload holds, up to the first that cannot be
/// read.
pub fn changes(payload: &[u8]) -> impl Iterator<Item = Result<Change<'_>>> {
    let mut r = Reader(payload);
    core::iter::from_fn(move || {
        if r.0.is_empty() {
            return None;
        }
        let change = Change::decode(&mut r);
        if change.is_err() {
            r.0 = &[];
        }
        Some(change)
    })
}

/// Which log blocks belong to: a volume's, at one generation.
#[derive(Debug, Clone, Copy)]
pub struct Log {
    crc: Checksum,
    /// Combined with every block's CRC.
    volume: u32,
    generation: u64,
}

impl Log {
    pub fn new(crc: Checksum, volume: &Id, generation: u64) -> Self {
        Self {
            crc,
            volume: crc(volume),
            generation,
        }
    }

    /// The frame in `block`, `None` if it is not whole or not of this log.
    pub fn frame<'a>(&self, block: &'a Block) -> Option<Frame<'a>> {
        let mut r = Reader(block);
        let crc = r.u32().ok()?;
        if (self.crc)(&block[4..]) ^ self.volume != crc {
            return None;
        }
        let (chain, generation) = (r.u32().ok()?, r.u64().ok()?);
        let (commit, index) = (r.u64().ok()?, r.u32().ok()?);
        let len = u16::from_le_bytes(r.array().ok()?);
        let last = r.u8().ok()? != 0;
        let payload = block[FRAME..].get(..len.into())?;
        (generation == self.generation && commit < NUMBER_MAX).then_some(Frame {
            crc,
            chain,
            commit,
            index,
            last,
            payload,
        })
    }
}

/// Encodes one record of a log, a block at a time.
#[derive(Debug, Clone)]
pub struct Writer {
    log: Log,
    block: Box<Block>,
    len: usize,
    index: u32,
}

impl Writer {
    /// A record of `commit` after the block whose CRC is `chain` (0 for
    /// the log's first).
    pub fn new(log: Log, commit: u64, chain: u32) -> Self {
        let mut block = Box::new([0; BLOCK]);
        block[4..8].copy_from_slice(&chain.to_le_bytes());
        block[8..16].copy_from_slice(&log.generation.to_le_bytes());
        block[16..24].copy_from_slice(&commit.to_le_bytes());
        Self {
            log,
            block,
            len: 0,
            index: 0,
        }
    }

    /// Adds `change`; `out` gets each block of the record that is full.
    pub fn push(&mut self, change: Change<'_>, out: &mut impl FnMut(&Block)) {
        match change {
            Change::Make { ino, dir, made } => {
                self.put(
                    &[&[1], &ino.to_le_bytes(), &[dir.into()], &made.to_le_bytes()],
                    out,
                );
            }
            Change::Free { ino } => self.put(&[&[2], &ino.to_le_bytes()], out),
            Change::Name { dir, ino, name } => {
                let len = [name.len() as u8];
                let (dir, ino) = (dir.to_le_bytes(), ino.to_le_bytes());
                self.put(&[&[3], &dir, &ino, &len, name], out);
            }
            Change::Unname { dir, name } => {
                let len = [name.len() as u8];
                self.put(&[&[4], &dir.to_le_bytes(), &len, name], out);
            }
            Change::Size { ino, size } => {
                self.put(&[&[5], &ino.to_le_bytes(), &size.to_le_bytes()], out);
            }
            Change::Held {
                ino,
                first,
                at,
                count,
            } => self.run(7, [ino, first, at, count], &[], out),
            Change::Written {
                ino,
                mut first,
                mut at,
                mut sums,
            } => {
                // As much as fits in each block.
                while !sums.is_empty() {
                    if PAYLOAD - self.len < RUN + 4 {
                        self.flush(false, out);
                    }
                    let room = (PAYLOAD - self.len - RUN) / 4 * 4;
                    let (now, later) = sums.split_at(room.min(sums.len()));
                    let count = (now.len() / 4) as u32;
                    self.run(6, [ino, first, at, count], now, out);
                    (first, at, sums) = (first + count, at + count, later);
                }
            }
        }
    }

    /// Ends the record, whose last block goes to `out`; returns the chain
    /// of the next one.
    pub fn finish(mut self, out: &mut impl FnMut(&Block)) -> u32 {
        self.flush(true, out)
    }

    fn run(&mut self, tag: u8, fields: [u32; 4], sums: &[u8], out: &mut impl FnMut(&Block)) {
        let [a, b, c, d] = fields.map(u32::to_le_bytes);
        self.put(&[&[tag], &a, &b, &c, &d, sums], out);
    }

    fn put(&mut self, parts: &[&[u8]], out: &mut impl FnMut(&Block)) {
        let len: usize = parts.iter().map(|p| p.len()).sum();
        if PAYLOAD - self.len < len {
            self.flush(false, out);
        }
        for part in parts {
            let at = FRAME + self.len;
            self.block[at..at + part.len()].copy_from_slice(part);
            self.len += part.len();
        }
    }

    fn flush(&mut self, last: bool, out: &mut impl FnMut(&Block)) -> u32 {
        let b = &mut self.block;
        b[24..28].copy_from_slice(&self.index.to_le_bytes());
        b[28..30].copy_from_slice(&(self.len as u16).to_le_bytes());
        b[30] = last.into();
        b[FRAME + self.len..].fill(0);
        let chain = (self.log.crc)(&b[4..]) ^ self.log.volume;
        b[..4].copy_from_slice(&chain.to_le_bytes());
        out(b);
        b[4..8].copy_from_slice(&chain.to_le_bytes());
        self.len = 0;
        self.index += 1;
        chain
    }
}

/// A whole block of a log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame<'a> {
    /// Its CRC, the chain of the block after it.
    pub crc: u32,
    pub chain: u32,
    pub commit: u64,
    pub index: u32,
    pub last: bool,
    pub payload: &'a [u8],
}

/// Where a log ends, and what was cut from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct End {
    /// Blocks of whole records from the log's start, and where the last
    /// record starts.
    pub blocks: u64,
    pub last_at: u64,
    /// The last whole record's commit, and the chain of the next one.
    pub commit: u64,
    pub chain: u32,
    /// The commit after it, if part of its record is there (design D4).
    pub dropped: Option<u64>,
}

/// Finds the end of a log from all its blocks in order.
#[derive(Debug)]
pub struct Scan {
    log: Log,
    end: Option<End>,
    /// Blocks seen, and where the record being read started, while it
    /// follows what came before.
    seen: u64,
    open: Option<Open>,
}

#[derive(Debug, Clone, Copy)]
struct Open {
    at: u64,
    index: u32,
    chain: u32,
    commit: Option<u64>,
}

impl Scan {
    pub fn new(log: Log) -> Self {
        Self {
            log,
            end: None,
            seen: 0,
            open: Some(Open {
                at: 0,
                index: 0,
                chain: 0,
                commit: None,
            }),
        }
    }

    /// Takes the log's next block. Refuses the volume when a commit is
    /// damaged and a later one is there: commits are written one at a time,
    /// so no power loss does that.
    pub fn feed(&mut self, block: &Block) -> Result<()> {
        let at = self.seen;
        self.seen += 1;
        let frame = self.log.frame(block);
        let follows = |o: &Open, f: &Frame<'_>| {
            f.chain == o.chain && f.index == o.index && o.commit.is_none_or(|c| c == f.commit)
        };
        match (self.open, frame) {
            (Some(o), Some(f)) if follows(&o, &f) => {
                let mut next = Open {
                    index: o.index + 1,
                    chain: f.crc,
                    commit: Some(f.commit),
                    ..o
                };
                if f.last {
                    self.end = Some(End {
                        blocks: at + 1,
                        last_at: o.at,
                        commit: f.commit,
                        chain: f.crc,
                        dropped: None,
                    });
                    next.at = at + 1;
                    next.index = 0;
                    next.commit = Some(f.commit + 1);
                }
                self.open = Some(next);
            }
            (open, frame) => {
                // The end, or damage: what is behind it tells.
                self.open = None;
                let end = self
                    .end
                    .as_mut()
                    .ok_or(Refused::Corrupt("the log's first record"))?;
                if open.is_some_and(|o| o.index > 0) {
                    end.dropped = Some(end.commit + 1);
                }
                if let Some(f) = frame.filter(|f| f.commit > end.commit) {
                    check(f.commit == end.commit + 1, "a commit before the last")?;
                    end.dropped = Some(f.commit);
                }
            }
        }
        Ok(())
    }

    /// The log's end, once every block was fed.
    pub fn finish(&self) -> Result<End> {
        let mut end = self.end.ok_or(Refused::Corrupt("the log's first record"))?;
        // A record that goes on past the log's last block.
        if self.open.is_some_and(|o| o.index > 0) {
            end.dropped = Some(end.commit + 1);
        }
        Ok(end)
    }
}

/// Blocks a part of a [`Map`] is for.
const PART: usize = 1024;

/// The place of each block of a file up to the last one written, or
/// [`HOLE`], while its log is read: in parts, each up to its last block
/// written, so that holes cost next to nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Map {
    parts: Vec<Vec<u32>>,
    /// The map in one piece, once the log is read ([`Tree::flatten`]).
    pub flat: Vec<u32>,
}

impl Map {
    /// Blocks up to the last one written.
    fn len(&self) -> usize {
        let last = self.parts.last().map_or(0, Vec::len);
        self.parts.len().saturating_sub(1) * PART + last
    }

    /// Bytes it takes, for tests.
    #[cfg(test)]
    fn memory(&self) -> usize {
        let parts = self.parts.iter().map(|p| p.capacity() * 4);
        parts.sum::<usize>() + self.parts.capacity() * size_of::<Vec<u32>>()
    }

    /// The places of the blocks from `first` on, `count` or up to the end of
    /// their part, and the entries touched to make them.
    fn places(&mut self, first: usize, count: usize) -> (&mut [u32], usize) {
        let (i, first) = (first / PART, first % PART);
        let end = PART.min(first + count);
        let parts = &mut self.parts;
        let more = (i + 1).saturating_sub(parts.len());
        if parts.capacity() <= i {
            let room = (i + 1).max(parts.len() + parts.len() / 8);
            parts.reserve_exact(room - parts.len());
        }
        parts.resize_with(parts.len() + more, Vec::new);
        let part = &mut parts[i];
        let holes = first.saturating_sub(part.len());
        grow(part, end);
        (&mut part[first..end], more + holes + end - first)
    }
}

/// A file or directory of a [`Tree`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// The commit that made it.
    pub made: u64,
    /// The directory that names it (the root names itself).
    pub parent: Option<u32>,
    pub body: Body,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    Dir(BTreeMap<Vec<u8>, u32>),
    /// Its size in bytes and its blocks.
    File {
        size: u64,
        blocks: Map,
    },
}

/// A volume's tree as its log gives it, checked change by change, so it
/// never takes more memory than [`Shape::memory`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tree {
    shape: Shape,
    /// By number; the root is [`ROOT`].
    pub nodes: Vec<Option<Node>>,
    /// Blocks the files span, at most [`Shape::blocks`].
    pub span: u32,
    /// Blocks of the data in use, one bit each.
    pub used: Vec<u64>,
    /// Entries of maps looked at so far: the time all this took.
    pub touched: u64,
    /// Blocks that [`Change::Held`] named so far.
    held: u64,
    /// Blocks placed of a change that is not over.
    placed: u32,
}

impl Tree {
    /// An empty tree: the root.
    pub fn new(shape: Shape) -> Self {
        let root = Node {
            made: 0,
            parent: Some(ROOT),
            body: Body::Dir(BTreeMap::new()),
        };
        Self {
            shape,
            nodes: vec![Some(root)],
            span: 0,
            used: vec![0; shape.data().div_ceil(64) as usize],
            touched: 0,
            held: 0,
            placed: 0,
        }
    }

    fn node(&mut self, ino: u32) -> Result<&mut Node> {
        self.nodes
            .get_mut(ino as usize)
            .and_then(Option::as_mut)
            .ok_or(Refused::Corrupt("a node's number"))
    }

    fn dir(&mut self, ino: u32) -> Result<&mut BTreeMap<Vec<u8>, u32>> {
        match &mut self.node(ino)?.body {
            Body::Dir(entries) => Ok(entries),
            Body::File { .. } => Err(Refused::Corrupt("a name in a file")),
        }
    }

    /// Applies one change of a record; `false` if it stopped half way as
    /// [`touched`](Self::touched) reached `until`: the same change, given
    /// again, goes on. So what comes before a stop is only what can be done
    /// twice, and the change counts as it ends.
    pub fn apply(&mut self, change: Change<'_>, until: u64) -> Result<bool> {
        match change {
            Change::Make { ino, dir, made } => {
                check(ino < self.shape.files, "a node's number")?;
                let i = ino as usize;
                if self.nodes.len() <= i {
                    self.nodes.resize(i + 1, None);
                }
                check(self.nodes[i].is_none(), "a node made twice")?;
                let body = if dir {
                    Body::Dir(BTreeMap::new())
                } else {
                    Body::File {
                        size: 0,
                        blocks: Map::default(),
                    }
                };
                self.nodes[i] = Some(Node {
                    made,
                    parent: None,
                    body,
                });
            }
            Change::Free { ino } => {
                let node = self.node(ino)?;
                check(node.parent.is_none(), "a named node freed")?;
                match &node.body {
                    Body::Dir(entries) => check(entries.is_empty(), "a full directory freed")?,
                    Body::File { .. } => {
                        if !self.cut(ino, 0, until)? {
                            return Ok(false);
                        }
                    }
                }
                self.nodes[ino as usize] = None;
            }
            Change::Name { dir, ino, name } => {
                let valid = (1..=NAME_MAX).contains(&name.len())
                    && !name.iter().any(|b| matches!(b, 0 | b'/'))
                    && !matches!(name, b"." | b"..");
                check(valid, "a file's name")?;
                self.dir(dir)?;
                let node = self.node(ino)?;
                check(node.parent.is_none(), "a node named twice")?;
                node.parent = Some(dir);
                let old = self.dir(dir)?.insert(name.to_vec(), ino);
                check(old.is_none(), "a name used twice")?;
            }
            Change::Unname { dir, name } => {
                let ino = self
                    .dir(dir)?
                    .remove(name)
                    .ok_or(Refused::Corrupt("a name removed"))?;
                self.node(ino)?.parent = None;
            }
            Change::Size { ino, size } => {
                let most = u64::from(self.shape.blocks) * BLOCK as u64;
                check(size <= most, "a file's size")?;
                if !self.cut(ino, size.div_ceil(BLOCK as u64) as usize, until)? {
                    return Ok(false);
                }
                if let Body::File { size: s, .. } = &mut self.node(ino)?.body {
                    *s = size;
                }
            }
            Change::Written {
                ino,
                first,
                at,
                sums,
            } => {
                if !self.place(ino, first, at, (sums.len() / 4) as u32, until)? {
                    return Ok(false);
                }
            }
            Change::Held {
                ino,
                first,
                at,
                count,
            } => {
                // Only the tree that begins a log has these, and it names
                // each block of its files once.
                let held = self.held + u64::from(count);
                let most = self.shape.blocks.into();
                check(held <= most, "more blocks held than the volume's")?;
                if !self.place(ino, first, at, count, until)? {
                    return Ok(false);
                }
                self.held = held;
            }
        }
        self.touched += 1;
        Ok(true)
    }

    /// Marks block `at` of the data as used or free; whether it was not so.
    fn mark(&mut self, at: u32, used: bool) -> bool {
        let (word, bit) = (&mut self.used[at as usize / 64], 1 << (at % 64));
        let was = *word & bit != 0;
        if used {
            *word |= bit;
        } else {
            *word &= !bit;
        }
        was != used
    }

    /// The map of file `ino`, taken out of the tree.
    fn take_map(&mut self, ino: u32) -> Result<Map> {
        match &mut self.node(ino)?.body {
            Body::File { blocks, .. } => Ok(core::mem::take(blocks)),
            Body::Dir(_) => Err(Refused::Corrupt("a directory's blocks")),
        }
    }

    /// Puts it back, `before` blocks long when it was taken.
    fn put_map(&mut self, ino: u32, map: Map, before: usize) -> Result<()> {
        self.span = self.span - before as u32 + map.len() as u32;
        if let Body::File { blocks, .. } = &mut self.node(ino)?.body {
            *blocks = map;
        }
        Ok(())
    }

    /// Drops the blocks of file `ino` from `len` on, and holes at the new
    /// end; `false` if it stopped before, as [`apply`](Self::apply) says.
    fn cut(&mut self, ino: u32, len: usize, until: u64) -> Result<bool> {
        let mut map = self.take_map(ino)?;
        let before = map.len();
        let mut over = false;
        while let Some(i) = map.parts.len().checked_sub(1) {
            let part = &mut map.parts[i];
            let keep = len.saturating_sub(i * PART);
            if part.len() <= keep && part.last().is_some_and(|&at| at != HOLE) {
                break;
            }
            if self.touched >= until {
                self.put_map(ino, map, before)?;
                return Ok(false);
            }
            self.touched += 1 + part.len() as u64;
            for &at in part.get(keep..).unwrap_or(&[]) {
                if at != HOLE {
                    self.mark(at, false);
                }
            }
            part.truncate(keep);
            while part.last() == Some(&HOLE) {
                part.pop();
            }
            part.shrink_to(part.len() + part.len() / 8);
            if part.is_empty() {
                map.parts.pop();
            }
            over = true;
        }
        if over {
            map.parts.shrink_to(map.parts.len() + map.parts.len() / 8);
        }
        self.put_map(ino, map, before)?;
        Ok(true)
    }

    /// Puts `count` blocks of file `ino` from `first` at `at`; `false` if it
    /// stopped before the last, as [`apply`](Self::apply) says.
    fn place(&mut self, ino: u32, first: u32, at: u32, count: u32, until: u64) -> Result<bool> {
        let data = self.shape.data();
        let in_data = at.checked_add(count).is_some_and(|end| end <= data);
        check(self.placed < count && in_data, "a block's place")?;
        let room = self.shape.blocks - self.span;
        let Body::File { size, blocks } = &self.node(ino)?.body else {
            return Err(Refused::Corrupt("a directory's blocks"));
        };
        let end = u64::from(first) + u64::from(count);
        check(end <= size.div_ceil(BLOCK as u64), "a block past the end")?;
        let more = end.saturating_sub(blocks.len() as u64);
        check(more <= room.into(), "more blocks than the volume's")?;
        let mut map = self.take_map(ino)?;
        let before = map.len();
        let mut free = true;
        while free && self.placed < count && self.touched < until {
            let first = (first + self.placed) as usize;
            let (slots, touched) = map.places(first, (count - self.placed) as usize);
            for (slot, at) in slots.iter_mut().zip(at + self.placed..) {
                free &= self.mark(at, true);
                let old = core::mem::replace(slot, at);
                if old != HOLE {
                    self.mark(old, false);
                }
            }
            self.placed += slots.len() as u32;
            self.touched += touched as u64;
        }
        self.put_map(ino, map, before)?;
        check(free, "a block in two places")?;
        let over = self.placed == count;
        if over {
            self.placed = 0;
        }
        Ok(over)
    }

    /// Puts the map of node `ino`, if it is a file, in one piece, once the
    /// log is read; `false` if it stopped before, as for
    /// [`apply`](Self::apply).
    pub fn flatten(&mut self, ino: usize, until: u64) -> bool {
        let Some(Body::File { blocks: map, .. }) = self.nodes[ino].as_mut().map(|n| &mut n.body)
        else {
            self.touched += 1;
            return true;
        };
        if map.flat.is_empty() {
            map.flat.reserve_exact(map.len());
        }
        while !map.parts.is_empty() {
            if self.touched >= until {
                return false;
            }
            let i = map.flat.len() / PART;
            let part = core::mem::take(&mut map.parts[i]);
            map.flat.extend_from_slice(&part);
            if i + 1 == map.parts.len() {
                map.parts = Vec::new();
            } else {
                map.flat.resize((i + 1) * PART, HOLE);
            }
            self.touched += PART as u64;
        }
        self.touched += 1;
        true
    }

    /// Whether the tree is whole once a commit was applied: every node has
    /// a name on a path from the root.
    pub fn check(&self) -> Result<()> {
        let mut reached = 1;
        let mut dirs = vec![ROOT];
        while let Some(dir) = dirs.pop() {
            let node = self.nodes[dir as usize].as_ref();
            let Some(Body::Dir(entries)) = node.map(|n| &n.body) else {
                continue;
            };
            // Each node has one name, so none is reached twice.
            reached += entries.len();
            dirs.extend(entries.values());
        }
        let nodes = self.nodes.iter().flatten().count();
        check(reached == nodes, "a node outside the tree")
    }
}

/// Makes `map` at least `len` long, with holes. It grows by an eighth, not
/// by doubling, as the memory for maps is set aside.
pub(crate) fn grow(map: &mut Vec<u32>, len: usize) {
    if map.capacity() < len {
        let room = len.max(map.len() + map.len() / 8);
        map.reserve_exact(room - map.len());
    }
    if map.len() < len {
        map.resize(len, HOLE);
    }
}

#[cfg(test)]
mod tests;
