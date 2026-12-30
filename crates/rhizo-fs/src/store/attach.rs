//! Making, removing and reading volumes (designs D2, D4 and D11 of
//! `add-volumes`).

use super::again;
use super::commit::{Disk, Stored};
use super::format::{
    self, Body, Checksum, End, Entry, FILES_MAX, Id, Log, Refused, Scan, Shape, TABLE, Table, Tree,
    VOLUMES, Writer,
};
use super::{Data, Op, REQUEST_MAX};
use crate::{BLOCK, Block, Ino, Inode, Lock, Node, ROOT, Tables, Volume, view};
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

/// Why a volume is not made, removed or grown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableError {
    /// Not a name a volume can have, or a size it cannot have.
    Invalid,
    Exists,
    NotFound,
    /// The store has [`VOLUMES`], or no hole large enough for the volume.
    Full,
    /// To grow it: less than it has.
    Smaller,
    /// To grow it: more than this, the most it was made for.
    Largest(Shape),
}

fn write(at: u64, block: Box<Block>) -> Op {
    let data = vec![Data(Arc::new(block))];
    Op::Write { at, data }
}

impl Table {
    /// The first table of a store never used, with the identity given.
    pub fn first(store: Id) -> Self {
        Self {
            generation: 1,
            store,
            volumes: Vec::new(),
        }
    }

    /// The table of a store of `disk` blocks from its first [`TABLE`], as
    /// [`decode`](Self::decode) gives it, and what makes it durable, which
    /// comes before any use of it. If a flush failed before, in this kernel
    /// or an earlier one, the host may show a table that it will never
    /// write: a volume used by it would be lost with it (design D3 of
    /// `grow-volumes`). Cut half way, the disk has this table or the one
    /// before it.
    pub fn open(
        blocks: [&Block; TABLE],
        disk: u64,
        crc: Checksum,
    ) -> Result<Option<(Self, Vec<Op>)>, Refused> {
        let table = Self::decode(blocks, disk, crc)?;
        Ok(table.map(|t| {
            let ops = t.write(crc);
            (t, ops)
        }))
    }

    /// What puts this table on disk. Each operation is started once the one
    /// before it is done; the table counts once all are, and until then the
    /// one before it, or this one.
    pub fn write(&self, crc: Checksum) -> Vec<Op> {
        let [header, entries] = self.encode(crc);
        let slot = self.generation % 2;
        let entries = write(2 + slot, entries);
        vec![entries, Op::Flush, write(slot, header), Op::Flush]
    }

    /// The holes between the volumes in a store of `disk` blocks: where each
    /// begins, and its blocks.
    fn holes(&self, disk: u64) -> Vec<(u64, u64)> {
        let ends = |v: &Entry| (v.start, v.start + v.room.region());
        let mut taken: Vec<(u64, u64)> = self.volumes.iter().map(ends).collect();
        taken.push((disk, disk));
        taken.sort_unstable();
        let mut start = TABLE as u64;
        let hole = |(from, to)| (core::mem::replace(&mut start, to), from);
        let holes = taken.into_iter().map(hole);
        holes
            .map(|(at, end)| (at, end.saturating_sub(at)))
            .collect()
    }

    /// The most that a new volume of `shape` can ever hold (design D2 of
    /// `grow-volumes`): `most` blocks, or, unless that is given, four times
    /// its size within a quarter of the largest hole, and no less than its
    /// size. As many files as a volume can have if two such volumes fit in
    /// that hole, as they take room for logs.
    pub fn room(&self, shape: Shape, most: Option<u32>, disk: u64) -> Shape {
        let hole = self.holes(disk).iter().map(|h| h.1).max().unwrap_or(0);
        let mut room = Shape {
            blocks: most.unwrap_or(shape.blocks),
            files: FILES_MAX,
            ..shape
        };
        if !room.is_valid() {
            return room; // no volume can have it
        }
        if room.region() * 2 > hole {
            room.files = shape.files;
        }
        if most.is_none() {
            let fits = |blocks| {
                let room = Shape { blocks, ..room };
                room.is_valid() && room.region() <= hole / 4
            };
            let (mut least, mut over) = (shape.blocks, shape.blocks.saturating_mul(4));
            if fits(over) {
                least = over;
            }
            while over - least > 1 {
                let middle = least + (over - least) / 2;
                match fits(middle) {
                    true => least = middle,
                    false => over = middle,
                }
            }
            room.blocks = least;
        }
        room
    }

    /// The table with an empty volume `name` more, which can grow to `room`,
    /// on a store of `disk` blocks, and what puts it there, as for
    /// [`write`](Self::write).
    pub fn create(
        &self,
        name: &[u8],
        id: Id,
        (shape, room): (Shape, Shape),
        disk: u64,
        crc: Checksum,
    ) -> Result<(Self, Vec<Op>), TableError> {
        let grows = shape.blocks <= room.blocks && shape.files <= room.files;
        let valid = shape.is_valid() && room.is_valid() && shape.cache == room.cache;
        if !format::is_volume_name(name) || !valid || !grows {
            return Err(TableError::Invalid);
        }
        if self.volumes.iter().any(|v| v.name == name) {
            return Err(TableError::Exists);
        }
        let holes = self.holes(disk);
        let first = holes.iter().find(|h| h.1 >= room.region());
        let &(start, _) = first
            .filter(|_| self.volumes.len() < VOLUMES)
            .ok_or(TableError::Full)?;
        let mut next = self.clone();
        next.generation += 1;
        next.volumes.push(Entry {
            name: name.to_vec(),
            id,
            start,
            shape,
            room,
        });
        // An empty tree in log 1, of generation 1, before anything names
        // the volume.
        let mut ops = Vec::new();
        let mut log_at = start + room.log_at(1);
        Writer::new(Log::new(crc, &id, 1), 1, 0).finish(&mut |b| {
            ops.push(write(log_at, Box::new(*b)));
            log_at += 1;
        });
        for generation in [0, 1] {
            ops.push(write(
                start + generation,
                format::header(generation, &id, crc),
            ));
        }
        ops.push(Op::Flush);
        ops.extend(next.write(crc));
        Ok((next, ops))
    }

    /// The table with volume `name` grown to `blocks` and `files` within its
    /// room, and what puts it there, as for [`write`](Self::write): nothing
    /// if it has that size already. If the volume is attached, it keeps its
    /// limits until all of that is done, and then takes the new ones
    /// ([`Growth`](super::Growth)); if any of it fails, it keeps them.
    pub fn grow(
        &self,
        name: &[u8],
        blocks: u32,
        files: u32,
        crc: Checksum,
    ) -> Result<(Self, Vec<Op>), TableError> {
        let mut next = self.clone();
        let of_name = next.volumes.iter_mut().find(|v| v.name == name);
        let Entry { shape, room, .. } = of_name.ok_or(TableError::NotFound)?;
        if blocks < shape.blocks || files < shape.files {
            return Err(TableError::Smaller);
        }
        if blocks > room.blocks || files > room.files {
            return Err(TableError::Largest(*room));
        }
        (shape.blocks, shape.files) = (blocks, files);
        if next == *self {
            return Ok((next, Vec::new()));
        }
        next.generation += 1;
        let ops = next.write(crc);
        Ok((next, ops))
    }

    /// The table without volume `name`, which is not attached, and what
    /// puts it there, as for [`write`](Self::write).
    pub fn remove(&self, name: &[u8], crc: Checksum) -> Result<(Self, Vec<Op>), TableError> {
        let mut next = self.clone();
        next.generation += 1;
        next.volumes.retain(|v| v.name != name);
        if next.volumes.len() == self.volumes.len() {
            return Err(TableError::NotFound);
        }
        let ops = next.write(crc);
        Ok((next, ops))
    }
}

/// The last commits of a volume that failed, to attach it again before the
/// VM ends: [`Volume::last`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Last {
    /// The last one acknowledged, and the last one whose record was flushed.
    /// They differ if only the header that names its log is in doubt.
    pub(crate) durable: u64,
    pub(crate) flushed: u64,
}

impl Last {
    /// Any commit found counts: none was made since the volume was attached.
    pub(crate) const UNKNOWN: Self = Self {
        durable: 0,
        flushed: u64::MAX,
    };
}

/// Blocks of files that one call of [`Attach::done`] goes through at most,
/// give or take a part of a map. With more left, the next request reads
/// again what comes next.
pub(super) const TOUCHED_MAX: u64 = 1 << 18;

/// Reads a volume from its region, a request at a time, and checks all of
/// it. Writes nothing. What it does grows with the blocks of the volume and
/// of its log.
#[derive(Debug)]
pub struct Attach {
    crc: Checksum,
    entry: Entry,
    last: Option<Last>,
    generation: u64,
    stage: Stage,
    /// The commit that did not check, if it was the last one.
    dropped: Option<u64>,
}

#[derive(Debug)]
enum Stage {
    /// The two header slots.
    Headers,
    /// The whole log, for where it ends.
    Scan {
        at: u64,
        scan: Box<Scan>,
    },
    /// The last record, for the CRCs of the blocks it wrote: its next
    /// block, the blocks to look at before that and how many there were so
    /// far, and the chain before it.
    Check {
        at: u64,
        end: End,
        sums: Vec<(u32, u32)>,
        wrote: usize,
        chain: u32,
    },
    /// The log up to its end, for the tree: the next block, and how many of
    /// its changes were applied.
    Apply {
        at: u64,
        changes: usize,
        end: End,
        tree: Box<Tree>,
    },
    /// The files' maps, each in one piece: the next node.
    Maps {
        ino: usize,
        end: End,
        tree: Box<Tree>,
    },
    Over {
        end: End,
        tree: Box<Tree>,
    },
}

impl Attach {
    /// Reads the volume `entry` of the store's table. If it failed since
    /// the VM started, `last` says where: a commit whose flush failed is
    /// dropped, as the host may show blocks of it that it will not keep.
    pub fn new(entry: Entry, last: Option<Last>, crc: Checksum) -> Self {
        Self {
            crc,
            entry,
            last,
            generation: 0,
            stage: Stage::Headers,
            dropped: None,
        }
    }

    fn log(&self) -> Log {
        Log::new(self.crc, &self.entry.id, self.generation)
    }

    /// The next read: the first block, counted from the start of the disk,
    /// and how many. `None` once the volume is read.
    pub fn next(&self) -> Option<(u64, usize)> {
        let (shape, room) = (&self.entry.shape, &self.entry.room);
        let log = |at: u64, end: u64| {
            let count = (end - at).min(REQUEST_MAX as u64) as usize;
            (room.log_at(self.generation % 2) + at, count)
        };
        let (at, count) = match &self.stage {
            Stage::Headers => (0, 2),
            Stage::Scan { at, .. } => log(*at, shape.log()),
            Stage::Check { at, end, sums, .. } if sums.is_empty() => log(*at, end.blocks),
            Stage::Check { sums, .. } => {
                let (first, count) = again::run(sums);
                (room.data_at() + u64::from(first), count)
            }
            Stage::Apply { at, end, .. } => log(*at, end.blocks),
            // It needs nothing of the disk but its answer, to go on then.
            Stage::Maps { .. } => (0, 1),
            Stage::Over { .. } => return None,
        };
        Some((self.entry.start + at, count))
    }

    /// Takes the blocks [`next`](Self::next) asked for: `read` copies the
    /// `i`th.
    pub fn done(&mut self, mut read: impl FnMut(usize, &mut Block)) -> Result<(), Refused> {
        let Some((_, count)) = self.next() else {
            return Ok(());
        };
        let blocks: Vec<Box<Block>> = (0..count)
            .map(|i| {
                let mut b = Box::new([0; BLOCK]);
                read(i, &mut b);
                b
            })
            .collect();
        let log = self.log();
        let shape = self.entry.shape;
        match &mut self.stage {
            Stage::Headers => {
                let slots = [&*blocks[0], &*blocks[1]];
                self.generation = format::generation(slots, &self.entry.id, self.crc)?;
                let scan = Box::new(Scan::new(self.log()));
                self.stage = Stage::Scan { at: 0, scan };
            }
            Stage::Scan { at, scan } => {
                let most = self.last.map_or(u64::MAX, |l| l.flushed);
                for b in &blocks {
                    let failed = log.frame(b).is_some_and(|f| f.commit > most);
                    if failed {
                        self.dropped = Some(most + 1);
                    }
                    scan.feed(if failed { &[0; BLOCK] } else { b })?;
                }
                *at += count as u64;
                if *at == shape.log() {
                    let end = scan.finish()?;
                    if let Some(last) = self.last {
                        format::check(end.commit >= last.durable, ACKNOWLEDGED)?;
                    }
                    self.dropped = end.dropped.or(self.dropped);
                    self.stage = Stage::Check {
                        at: end.last_at,
                        end,
                        sums: Vec::new(),
                        wrote: 0,
                        chain: 0,
                    };
                }
            }
            Stage::Check {
                at,
                end,
                sums,
                wrote,
                chain,
            } => {
                if sums.is_empty() {
                    for b in &blocks {
                        let frame = log.frame(b).ok_or(CHANGED)?;
                        if frame.index == 0 {
                            *chain = frame.chain;
                        }
                        again::written(frame.payload, &shape, sums)?;
                    }
                    *at += count as u64;
                    // A commit's blocks were all in the cache as it began.
                    *wrote += sums.len();
                    let most = shape.cache as usize;
                    format::check(*wrote <= most, "a commit larger than the cache")?;
                } else {
                    let mut looked = sums.iter().zip(&blocks);
                    let whole = looked.all(|((_, sum), b)| (self.crc)(&b[..]) == *sum);
                    sums.drain(..count);
                    if !whole {
                        // Its data did not all reach the disk: the volume
                        // is as at the commit before.
                        if end.last_at == 0 {
                            return Err(Refused::Corrupt("the log's first record"));
                        }
                        if self.last.is_some_and(|l| l.durable == end.commit) {
                            return Err(Refused::Corrupt(ACKNOWLEDGED));
                        }
                        self.dropped = Some(end.commit);
                        let end = End {
                            blocks: end.last_at,
                            commit: end.commit - 1,
                            chain: *chain,
                            ..*end
                        };
                        self.stage = apply(end, shape);
                        return Ok(());
                    }
                }
                if sums.is_empty() && *at == end.blocks {
                    self.stage = apply(*end, shape);
                }
            }
            Stage::Apply {
                at,
                changes,
                end,
                tree,
            } => {
                let until = tree.touched + TOUCHED_MAX;
                for b in &blocks {
                    let frame = log.frame(b).ok_or(CHANGED)?;
                    for change in format::changes(frame.payload).skip(*changes) {
                        if tree.touched >= until || !tree.apply(change?, until)? {
                            return Ok(());
                        }
                        *changes += 1;
                    }
                    *at += 1;
                    *changes = 0;
                }
                if *at == end.blocks {
                    tree.check()?;
                    let empty = Box::new(Tree::new(shape));
                    let tree = core::mem::replace(tree, empty);
                    self.stage = maps(0, *end, tree, until);
                }
            }
            Stage::Maps { ino, end, tree } => {
                let until = tree.touched + TOUCHED_MAX;
                let empty = Box::new(Tree::new(shape));
                let tree = core::mem::replace(tree, empty);
                self.stage = maps(*ino, *end, tree, until);
            }
            Stage::Over { .. } => {}
        }
        Ok(())
    }

    /// Blocks of files it went through so far, for tests.
    #[cfg(test)]
    pub(super) fn touched(&self) -> u64 {
        match &self.stage {
            Stage::Apply { tree, .. } | Stage::Maps { tree, .. } | Stage::Over { tree, .. } => {
                tree.touched
            }
            _ => 0,
        }
    }

    /// The commit that was dropped, if the last one did not check: the
    /// volume is as at the one before (design D4).
    pub fn dropped(&self) -> Option<u64> {
        self.dropped
    }

    /// The volume, behind the lock `lock` makes, once [`next`](Self::next)
    /// has nothing more to read.
    pub fn finish(self, lock: impl FnOnce(Tables) -> Box<dyn Lock>) -> Option<Volume> {
        let Stage::Over { end, tree } = self.stage else {
            return None;
        };
        let mut t = Tables::new();
        t.own.fd_limit = usize::MAX;
        t.opened = Some(Box::default());
        t.inodes.clear();
        let (mut made, mut numbers) = (Vec::new(), Vec::new());
        for (ino, node) in tree.nodes.into_iter().enumerate() {
            made.push(node.as_ref().map_or(0, |n| n.made));
            let Some(node) = node else {
                numbers.push(ino as Ino);
                t.inodes.push(None);
                continue;
            };
            let parent = node.parent.unwrap_or(ROOT);
            let node = match node.body {
                Body::Dir(entries) => {
                    let entries = entries.into_iter().map(|(n, i)| (n.into(), i)).collect();
                    t.names += view::names_of(&entries);
                    Node::Dir { entries, parent }
                }
                Body::File { size, blocks } => Node::Stored(Stored {
                    size,
                    map: blocks.flat,
                }),
            };
            t.inodes.push(Some(Arc::new(Inode { links: 1, node })));
        }
        let disk = Disk::new(
            self.crc,
            &self.entry,
            self.generation,
            &end,
            tree.span,
            tree.used,
            made,
            numbers,
            self.last,
        );
        t.views.get_or_insert_default().disk = Some(Box::new(disk));
        Some(Volume::on_disk(t, lock))
    }
}

const ACKNOWLEDGED: &str = "a commit that was acknowledged";
/// The disk gave other blocks than a moment ago.
const CHANGED: Refused = Refused::Corrupt("a log that changes");

fn apply(end: End, shape: Shape) -> Stage {
    Stage::Apply {
        at: 0,
        changes: 0,
        end,
        tree: Box::new(Tree::new(shape)),
    }
}

/// Puts the maps of `tree` in one piece each, from node `ino` on.
fn maps(mut ino: usize, end: End, mut tree: Box<Tree>, until: u64) -> Stage {
    while ino < tree.nodes.len() {
        if !tree.flatten(ino, until) {
            return Stage::Maps { ino, end, tree };
        }
        ino += 1;
    }
    Stage::Over { end, tree }
}
