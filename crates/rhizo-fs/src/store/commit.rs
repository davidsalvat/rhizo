//! Commits of a volume (designs D4 and D6 of `add-volumes`).
//!
//! Changes gather in memory. When a commit begins, the changes so far are
//! set apart as its own; each changed block gets a free place on disk, and
//! what the commit replaced or removed keeps its place until the commit is
//! durable. Then its data is written, its record in the log, and one flush
//! makes both durable. If the log has no room for the record, the whole
//! tree is written to the other log instead, then the header that names
//! it; calls that change the volume wait while the tree is read for that.
//! Before the first commit the last one is written [`Again`].

use super::again::Again;
use super::attach::Last;
use super::cache::{Cache, Key, State};
use super::format::{self, Change, Checksum, HOLE, Id, Log, Shape, Writer, grow};
use super::{Data, Op, REQUEST_MAX, Request, Shared};
use crate::{BLOCK, Block, Error, Fd, Ino, Inode, Node, ROOT, Result, Tables};
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Bound::{Excluded, Unbounded};
use rhizo_hal::index;

/// Milliseconds after which a change is committed though nobody asked.
pub const COMMIT_MS: u64 = 5000;
/// Requests a volume has in flight at most, of the device's 16, and reads
/// among them while a commit is under way, so that they never hold it up.
pub(super) const FLYING_MAX: usize = 8;
const READS_MAX: usize = FLYING_MAX / 2;
/// Bytes that changed names and sizes may take in memory before a commit
/// must take them.
const CHANGES_MAX: usize = 64 << 10;
/// Steps of an encoding in one call at most: of a tree of many files,
/// whole passes may put nothing in the record.
const STEPS_MAX: usize = 1024;
/// What one takes besides a name.
const CHANGE_COST: usize = 128;

/// A regular file of a volume: the place of each block up to the last one
/// written, or [`HOLE`]; a dirty block has none yet, or its old one.
#[derive(Debug, Clone, Default)]
pub(crate) struct Stored {
    pub(crate) size: u64,
    pub(crate) map: Vec<u32>,
}

/// A node by its number and the commit that made it, as numbers are used
/// again.
type NodeId = (Ino, u64);

/// A set of blocks of the volume's data.
#[derive(Debug, Clone)]
struct Places(Vec<u64>);

impl Places {
    fn new(blocks: u32) -> Self {
        Self(vec![0; blocks.div_ceil(64) as usize])
    }

    /// As [`new`](Self::new), `None` if there is no memory for it.
    fn try_new(blocks: u32) -> Option<Self> {
        let words = blocks.div_ceil(64) as usize;
        let mut set = Vec::new();
        set.try_reserve_exact(words).ok()?;
        set.resize(words, 0);
        Some(Self(set))
    }

    /// Takes what is in `old`, of no more blocks, and changes places
    /// with it.
    fn take(&mut self, old: &mut Self) {
        self.0[..old.0.len()].copy_from_slice(&old.0);
        core::mem::swap(self, old);
    }

    fn add(&mut self, at: u32) {
        self.0[at as usize / 64] |= 1 << (at % 64);
    }

    /// The first block from `from` on that is not in the set.
    fn absent(&self, from: u32, blocks: u32) -> Option<u32> {
        let mut at = from;
        while at < blocks {
            let free = !self.0[at as usize / 64] >> (at % 64);
            if free != 0 {
                return Some(at + free.trailing_zeros()).filter(|&at| at < blocks);
            }
            at = (at / 64 + 1) * 64;
        }
        None
    }
}

/// What an attached volume needs to take the limits its entry in the table
/// has now (design D3 of `grow-volumes`): made before the table is written,
/// so that nothing is left to fail once it is, and out of the volume's lock.
#[derive(Debug)]
pub struct Growth {
    id: Id,
    shape: Shape,
    used: Places,
    freed: Places,
}

impl Growth {
    /// `None` if there is no memory for it.
    pub fn new(entry: &format::Entry) -> Option<Self> {
        Some(Self {
            id: entry.id,
            shape: entry.shape,
            used: Places::try_new(entry.shape.data())?,
            freed: Places::try_new(entry.shape.data())?,
        })
    }
}

/// What a volume's [`Tables`] have besides those of a tree in memory.
#[derive(Debug, Clone)]
pub(crate) struct Disk {
    crc: Checksum,
    id: Id,
    /// First block of the volume's region.
    start: u64,
    shape: Shape,
    /// Where the parts of the region are ([`Entry::room`]).
    room: Shape,
    cache: Cache,
    /// Blocks the files span (see [`Shape::blocks`]).
    span: u32,
    /// Places in use, and those of them that no file has any more. The last
    /// commit on disk still has these: they are free for the commit after
    /// the next one, which begins when the next one is durable.
    used: Places,
    freed: Places,
    /// Where the search for a free place goes on.
    cursor: u32,
    /// The commit that made each node, by number, and the numbers free
    /// below it.
    made: Vec<u64>,
    numbers: Vec<Ino>,
    /// Names changed since the last commit began, by directory, each with
    /// what it named then.
    names: BTreeMap<(NodeId, Vec<u8>), Option<NodeId>>,
    /// Files changed since, each with the fewest blocks it was cut to
    /// ([`HOLE`] if it was not).
    files: BTreeMap<Ino, u32>,
    /// Bytes those two take.
    changes: usize,
    /// When the first of these changes was seen, and whether a call waits
    /// for them to be durable.
    since: Option<u64>,
    wanted: bool,
    /// The last commit begun, the last one durable, and the one between.
    number: u64,
    durable: u64,
    commit: Option<Commit>,
    /// Until the first commit: the last one, to be written again, and
    /// whether that began.
    again: Option<Again>,
    writes_again: bool,
    /// What was known of the volume when it was attached, if it had failed.
    last: Option<Last>,
    /// The log in use, its blocks taken and the chain of its next record.
    generation: u64,
    log_end: u64,
    chain: u32,
    /// Reads not sent yet, requests in flight, and the next tag.
    reads: VecDeque<(u32, Read)>,
    flying: BTreeMap<u32, Flying>,
    tag: u32,
    /// The block a file read in order needs next.
    ahead: Key,
    /// Whether blocks were written, or sent to be, that no commit made
    /// durable yet.
    in_doubt: bool,
    failed: bool,
}

/// A read of `count` blocks of a file, from `key`, at `place`.
#[derive(Debug, Clone, Copy)]
struct Read {
    key: Key,
    place: u32,
    count: u32,
}

#[derive(Debug, Clone)]
enum Flying {
    Read(Read),
    /// Blocks of the commit's data, by place in its list.
    Data(core::ops::Range<usize>),
    /// Other blocks of the commit.
    Log,
    Flush,
    /// What [`Again`] asked for.
    Again,
}

/// A block of a commit's data; `data` until it is on disk.
#[derive(Debug, Clone)]
struct Changed {
    key: Key,
    place: u32,
    data: Option<Shared>,
    sum: u32,
    /// Whether its file has a name: data of one without is on disk only to
    /// make room in the cache, and no record speaks of it.
    named: bool,
}

/// The commit under way.
#[derive(Clone)]
struct Commit {
    data: Vec<Changed>,
    /// How many of them were sent.
    sent: usize,
    /// The record, a block at a time, and where the next one goes in the
    /// log.
    writer: Option<Writer>,
    ready: VecDeque<Shared>,
    log_at: u64,
    chain: u32,
    /// What the record still lacks.
    rest: Rest,
    /// Writes in flight.
    writes: usize,
    end: End,
}

impl core::fmt::Debug for Commit {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Commit({:?})", self.end)
    }
}

#[derive(Debug, Clone)]
enum Rest {
    /// The runs of `data` from here on.
    Runs(usize),
    /// The tree, from here on: the record goes to the other log.
    Tree(Cursor),
}

/// What is left once everything is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// A flush, then a header if the record went to the other log.
    Flush,
    Header,
    HeaderFlush,
}

/// Where the encoding of a whole tree goes on.
#[derive(Debug, Clone, Default)]
struct Cursor {
    pass: Pass,
    ino: usize,
    /// The last name of directory `ino` encoded, or the blocks of file
    /// `ino`.
    name: Vec<u8>,
    block: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Pass {
    #[default]
    Nodes,
    Names,
    Blocks,
    Over,
}

/// Appends a record's block to `ready`.
fn queue(ready: &mut VecDeque<Shared>, block: &Block) {
    ready.push_back(Arc::new(Box::new(*block)));
}

impl Disk {
    /// The volume whose log ends as given, with the tree's counts.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        crc: Checksum,
        entry: &format::Entry,
        generation: u64,
        end: &format::End,
        span: u32,
        used: Vec<u64>,
        made: Vec<u64>,
        numbers: Vec<Ino>,
        last: Option<Last>,
    ) -> Self {
        let shape = entry.shape;
        Self {
            crc,
            id: entry.id,
            start: entry.start,
            shape,
            room: entry.room,
            cache: Cache::new(shape.cache as usize),
            span,
            used: Places(used),
            freed: Places::new(shape.data()),
            cursor: 0,
            made,
            numbers,
            names: BTreeMap::new(),
            files: BTreeMap::new(),
            changes: 0,
            since: None,
            wanted: false,
            number: end.commit,
            durable: end.commit,
            commit: None,
            again: Some(Again::new(crc, entry, generation, end)),
            writes_again: false,
            last,
            generation,
            log_end: end.blocks,
            chain: end.chain,
            reads: VecDeque::new(),
            flying: BTreeMap::new(),
            tag: 0,
            ahead: (ROOT, 0),
            in_doubt: false,
            failed: false,
        }
    }

    /// The number of a node made now; `None` if the volume has as many as
    /// it may.
    pub(crate) fn new_number(&mut self) -> Option<Ino> {
        let ino = match self.numbers.pop() {
            Some(ino) => ino,
            None if self.made.len() < self.shape.files as usize => {
                self.made.push(0);
                (self.made.len() - 1) as Ino
            }
            None => return None,
        };
        self.made[ino as usize] = self.number + 1;
        Some(ino)
    }

    /// Takes the limits of `more`, and leaves it what it had for the old
    /// ones; `false`, having changed nothing, if it is not for this volume.
    fn grow(&mut self, more: &mut Growth) -> bool {
        let (now, new) = (&self.shape, &more.shape);
        let grows = now.blocks <= new.blocks && now.files <= new.files && now.cache == new.cache;
        if more.id != self.id || !grows {
            return false;
        }
        more.used.take(&mut self.used);
        more.freed.take(&mut self.freed);
        self.shape = more.shape;
        true
    }

    /// The volume's identity.
    pub(crate) fn id(&self) -> Id {
        self.id
    }

    /// The commit that made node `ino`, in use.
    pub(crate) fn made(&self, ino: Ino) -> Option<u64> {
        self.made.get(ino as usize).copied()
    }

    fn id_of(&self, ino: Ino) -> NodeId {
        (ino, self.made[ino as usize])
    }

    /// Notes that `name` of directory `dir` names `after` and no longer
    /// `before`.
    pub(crate) fn renamed(
        &mut self,
        dir: Ino,
        name: &[u8],
        before: Option<Ino>,
        after: Option<Ino>,
    ) {
        let before = before.map(|i| self.id_of(i));
        let after = after.map(|i| self.id_of(i));
        let key = (self.id_of(dir), name.to_vec());
        let cost = CHANGE_COST + name.len();
        match self.names.get(&key) {
            None => {
                self.names.insert(key, before);
                self.changes += cost;
            }
            // As it was when the last commit began: no change.
            Some(first) if *first == after => {
                self.names.remove(&key);
                self.changes -= cost;
            }
            Some(_) => {}
        }
    }

    /// Notes that file `ino` changed, and that it was cut to `blocks`.
    fn changed(&mut self, ino: Ino, cut: u32) {
        let changes = &mut self.changes;
        let entry = self.files.entry(ino).or_insert_with(|| {
            *changes += CHANGE_COST;
            HOLE
        });
        *entry = cut.min(*entry);
    }

    fn works(&self) -> Result<()> {
        match self.failed {
            true => Err(Error::Io),
            false => Ok(()),
        }
    }

    fn has_changes(&self) -> bool {
        !self.names.is_empty() || !self.files.is_empty()
    }

    fn is_committing(&self) -> bool {
        self.commit.is_some() || self.again.is_some() && self.writes_again
    }

    /// Whether the tree is being read for the other log.
    fn is_reading_tree(&self) -> bool {
        self.commit
            .as_ref()
            .is_some_and(|c| matches!(c.rest, Rest::Tree(_)) && c.writer.is_some())
    }

    /// Cuts file `stored`, number `ino`, to `blocks` blocks.
    fn cut(&mut self, ino: Ino, stored: &mut Stored, blocks: usize) {
        let gone = stored.map.get(blocks..).unwrap_or(&[]);
        self.span -= gone.len() as u32;
        for &at in gone {
            if at != HOLE {
                self.freed.add(at);
            }
        }
        stored.map.truncate(blocks);
        stored.map.shrink_to(blocks + blocks / 8);
        self.cache
            .remove_from(ino, u32::try_from(blocks).unwrap_or(HOLE));
    }

    /// Node `ino`, `stored` if it is a file, is gone.
    fn free(&mut self, ino: Ino, stored: Option<&mut Stored>) {
        if let Some(stored) = stored {
            self.cut(ino, stored, 0);
        }
        if self.files.remove(&ino).is_some() {
            self.changes -= CHANGE_COST;
        }
        self.numbers.push(ino);
    }

    /// A free place for a block.
    fn place(&mut self) -> Option<u32> {
        let blocks = self.shape.data();
        let at = self
            .used
            .absent(self.cursor, blocks)
            .or_else(|| self.used.absent(0, blocks))?;
        self.used.add(at);
        self.cursor = at + 1;
        Some(at)
    }

    /// Block `key` of file `stored` is needed: whether it is there, or will
    /// be. `len` is how much of the file from it on the call asks for.
    fn fetch(&mut self, key: Key, stored: &Stored, len: usize) {
        if self.cache.state(key).is_some() {
            return; // on its way
        }
        let (ino, first) = key;
        let asked = match first == 0 || key == self.ahead {
            true => REQUEST_MAX,
            false => len.div_ceil(BLOCK).clamp(1, REQUEST_MAX),
        };
        let map = &stored.map[first as usize..];
        let mut read = Read {
            key,
            place: map[0],
            count: 0,
        };
        // As far as the blocks follow each other on disk.
        for (block, &at) in (first..).zip(map).take(asked) {
            let next = (ino, block);
            if at != read.place + read.count
                || self.cache.state(next).is_some()
                || !self.cache.make_room()
            {
                break;
            }
            self.cache.load(next, self.tag);
            read.count += 1;
        }
        if read.count > 0 {
            self.ahead = (ino, first + read.count);
            self.reads.push_back((self.tag, read));
            self.tag = self.tag.wrapping_add(1);
        }
    }

    /// Sends `op`, which is `what`.
    fn send(&mut self, what: Flying, op: Op) -> Option<Request> {
        let tag = self.tag;
        self.tag = self.tag.wrapping_add(1);
        self.in_doubt |= matches!(op, Op::Write { .. });
        self.flying.insert(tag, what);
        Some(Request { tag, op })
    }

    /// The next request of the commit under way.
    fn commit_request(&mut self, tables: &Tables) -> Option<Request> {
        let data_at = self.start + self.room.data_at();
        let c = self.commit.as_mut()?;
        if c.sent < c.data.len() {
            let first = c.sent;
            let at = c.data[first].place;
            let mut data = Vec::new();
            for (changed, place) in c.data[first..].iter_mut().zip(at..).take(REQUEST_MAX) {
                if changed.place != place {
                    break;
                }
                let block = changed.data.clone().expect("not sent yet");
                changed.sum = (self.crc)(&block[..]);
                data.push(Data(block));
            }
            c.sent += data.len();
            c.writes += 1;
            let what = Flying::Data(first..c.sent);
            let at = data_at + u64::from(at);
            return self.send(what, Op::Write { at, data });
        }
        c.encode(tables, &self.made);
        if !c.ready.is_empty() {
            let n = c.ready.len().min(REQUEST_MAX);
            let data: Vec<Data> = c.ready.drain(..n).map(Data).collect();
            let generation = self.generation + u64::from(c.is_whole());
            let at = self.start + self.room.log_at(generation % 2) + c.log_at;
            c.log_at += n as u64;
            c.writes += 1;
            return self.send(Flying::Log, Op::Write { at, data });
        }
        if c.writes > 0 || c.writer.is_some() {
            return None;
        }
        match c.end {
            End::Flush | End::HeaderFlush => {
                c.writes += 1;
                self.send(Flying::Flush, Op::Flush)
            }
            End::Header => {
                c.end = End::HeaderFlush;
                c.writes += 1;
                let next = self.generation + 1;
                let block = format::header(next, &self.id, self.crc);
                let at = self.start + next % 2;
                let data = vec![Data(Arc::new(block))];
                self.send(Flying::Log, Op::Write { at, data })
            }
        }
    }

    /// A flush ended: the commit is durable, or its header is next.
    fn flushed(&mut self) {
        let Some(mut c) = self.commit.take() else {
            return;
        };
        c.writes -= 1;
        if c.is_whole() {
            if c.end == End::Flush {
                c.end = End::Header;
                self.commit = Some(c);
                return;
            }
            self.generation += 1;
        }
        self.log_end = c.log_at;
        self.chain = c.chain;
        self.durable = self.number;
        self.in_doubt = false;
    }

    /// [`Volume::flush_failed`](crate::Volume::flush_failed).
    pub(crate) fn flush_failed(&mut self) -> bool {
        let fails = self.in_doubt && !self.failed;
        self.failed |= fails;
        fails
    }

    /// The result of request `tag`; `read` gives each block of a read.
    /// Says why if the volume fails though the request did not.
    fn done(
        &mut self,
        tag: u32,
        ok: bool,
        mut read: impl FnMut(usize, &mut Block),
    ) -> core::result::Result<(), &'static str> {
        let Some(what) = self.flying.remove(&tag) else {
            return Ok(());
        };
        if !ok {
            self.failed = true;
        }
        if self.failed {
            return Ok(());
        }
        match what {
            Flying::Read(r) => {
                let (ino, first) = r.key;
                for i in 0..r.count {
                    let fill = |b: &mut Block| read(i as usize, b);
                    self.cache.loaded((ino, first + i), tag, fill);
                }
            }
            Flying::Data(range) => {
                let c = self.commit.as_mut().expect("a commit is under way");
                c.writes -= 1;
                for changed in &mut c.data[range] {
                    changed.data = None;
                    self.cache.written(changed.key);
                }
            }
            Flying::Log => {
                let c = self.commit.as_mut().expect("a commit is under way");
                c.writes -= 1;
            }
            Flying::Flush => self.flushed(),
            Flying::Again => {
                let again = self.again.as_mut().expect("under way");
                let over = again.done(read);
                self.failed = over.is_err();
                if over? {
                    self.again = None;
                    self.in_doubt = false;
                }
            }
        }
        Ok(())
    }
}

impl Commit {
    fn is_whole(&self) -> bool {
        matches!(self.rest, Rest::Tree(_))
    }

    /// Encodes more of the record, a request's worth at a time.
    fn encode(&mut self, tables: &Tables, made: &[u64]) {
        for _ in 0..STEPS_MAX {
            let Some(writer) = &mut self.writer else {
                return;
            };
            if self.ready.len() >= REQUEST_MAX {
                return;
            }
            let ready = &mut self.ready;
            let out = &mut |b: &Block| queue(ready, b);
            let over = match &mut self.rest {
                Rest::Tree(at) => {
                    at.step(tables, made, &mut |c| writer.push(c, out));
                    at.pass == Pass::Over
                }
                Rest::Runs(at) => {
                    let left = &self.data[*at..];
                    let follows = |i: usize| {
                        let ((ino, block), place) = (left[0].key, left[0].place);
                        let next = (ino, block + i as u32);
                        left[i].key == next && left[i].place == place + i as u32
                    };
                    let count = (0..left.len()).take_while(|&i| follows(i)).count();
                    if let Some(first) = left.first() {
                        let sums = left[..count].iter().flat_map(|c| c.sum.to_le_bytes());
                        let sums: Vec<u8> = sums.collect();
                        if first.named {
                            let run = Change::Written {
                                ino: first.key.0,
                                first: first.key.1,
                                at: first.place,
                                sums: &sums,
                            };
                            writer.push(run, out);
                        }
                    }
                    *at += count;
                    *at == self.data.len()
                }
            };
            if over && let Some(writer) = self.writer.take() {
                self.chain = writer.finish(&mut |b| queue(&mut self.ready, b));
            }
        }
    }
}

impl Cursor {
    /// Hands `push` the next few changes that make the tree of `tables`.
    fn step(&mut self, tables: &Tables, made: &[u64], push: &mut dyn FnMut(Change<'_>)) {
        const FEW: usize = 64;
        let Some(slot) = tables.inodes.get(self.ino) else {
            self.pass = match self.pass {
                Pass::Nodes => Pass::Names,
                Pass::Names => Pass::Blocks,
                Pass::Blocks | Pass::Over => Pass::Over,
            };
            self.ino = 0;
            return;
        };
        let ino = self.ino as Ino;
        let named = slot.as_deref().filter(|i| i.links > 0);
        let more = match (self.pass, named.map(|i| &i.node)) {
            (Pass::Nodes, Some(node)) => {
                if ino != ROOT {
                    push(Change::Make {
                        ino,
                        dir: matches!(node, Node::Dir { .. }),
                        made: made[self.ino],
                    });
                }
                false
            }
            (Pass::Names, Some(Node::Dir { entries, .. })) => {
                let from = match self.name.is_empty() {
                    true => Unbounded,
                    false => Excluded(&self.name[..]),
                };
                let mut last = None;
                for (name, &node) in entries.range::<[u8], _>((from, Unbounded)).take(FEW) {
                    push(Change::Name {
                        dir: ino,
                        ino: node,
                        name,
                    });
                    last = Some(name.to_vec());
                }
                self.name = last.unwrap_or_default();
                !self.name.is_empty()
            }
            (Pass::Blocks, Some(Node::Stored(file))) => {
                if self.block == 0 {
                    let size = file.size;
                    push(Change::Size { ino, size });
                }
                for _ in 0..FEW {
                    let Some(&at) = file.map.get(self.block) else {
                        break;
                    };
                    let left = file.map[self.block..].iter();
                    let count = match at {
                        HOLE => left.take_while(|&&p| p == HOLE).count(),
                        _ => left.zip(at..).take_while(|&(&p, q)| p == q).count(),
                    };
                    if at != HOLE {
                        push(Change::Held {
                            ino,
                            first: self.block as u32,
                            at,
                            count: count as u32,
                        });
                    }
                    self.block += count;
                }
                self.block < file.map.len()
            }
            _ => false,
        };
        if !more {
            self.ino += 1;
            self.block = 0;
        }
    }
}

/// The calls on a volume's files. Those that need the disk fail with
/// [`Error::Wait`] and are made again later.
impl Tables {
    pub(crate) fn disk(&self) -> Option<&Disk> {
        self.views()?.disk.as_deref()
    }

    pub(crate) fn disk_mut(&mut self) -> Option<&mut Disk> {
        self.views.as_mut()?.disk.as_deref_mut()
    }

    /// Runs `f` with these tables' disk beside them.
    fn with_disk<R>(&mut self, f: impl FnOnce(&mut Self, &mut Disk) -> R) -> Option<R> {
        let mut disk = self.views.as_mut()?.disk.take()?;
        let out = f(self, &mut disk);
        self.views.as_mut()?.disk = Some(disk);
        Some(out)
    }

    /// Whether the volume takes a change now: `Wait` while its tree is
    /// read for the other log, or if a commit must first take the changes
    /// there are.
    pub(crate) fn admit_change(&mut self) -> Result<()> {
        self.with_disk(Self::admit).unwrap_or(Ok(()))
    }

    fn admit(&mut self, d: &mut Disk) -> Result<()> {
        if d.changes >= CHANGES_MAX && d.commit.is_none() {
            self.begin(d);
        }
        match d.is_reading_tree() || d.changes >= CHANGES_MAX {
            true => Err(Error::Wait),
            false => Ok(()),
        }
    }

    /// The stored file `fd` is open on, if `d` works.
    fn stored(&mut self, d: &Disk, fd: Fd) -> Result<(Ino, &mut Stored)> {
        d.works()?;
        let (ino, _) = self.file(fd)?;
        match &mut self.inode_mut(ino).node {
            Node::Stored(file) => Ok((ino, file)),
            _ => Err(Error::Invalid),
        }
    }

    /// [`read_with`](Self::read_with) of a volume's file, out of the way of
    /// files in memory; [`Error::IsDir`] without a disk.
    #[cold]
    #[inline(never)]
    pub(crate) fn read_stored(
        &mut self,
        fd: Fd,
        at: u64,
        len: usize,
        drain: impl FnOnce(&[u8]) -> bool,
    ) -> Result<Option<usize>> {
        self.with_disk(|t, d| {
            let (ino, file) = t.stored(d, fd)?;
            let off = (at % BLOCK as u64) as usize;
            let left = file.size.saturating_sub(at);
            let n = left.min((BLOCK - off).min(len) as u64) as usize;
            if n == 0 {
                return Ok(Some(0));
            }
            // Within the size, so within `u32`.
            let key = (ino, (at / BLOCK as u64) as u32);
            if let Some(block) = d.cache.hit(key) {
                return Ok(drain(&block[off..off + n]).then_some(n));
            }
            let place = index::get(&file.map, key.1 as usize)
                .copied()
                .unwrap_or(HOLE);
            if place == HOLE && d.cache.state(key).is_none() {
                return Ok(drain(&[0; BLOCK][..n]).then_some(n));
            }
            d.fetch(key, file, off + len.min(left as usize));
            Err(Error::Wait)
        })
        .unwrap_or(Err(Error::IsDir))
    }

    /// Makes sure block `key` of stored file `fd` can be written, `whole`
    /// if nothing it holds stays.
    fn admit_write(&mut self, d: &mut Disk, fd: Fd, key: Key, whole: bool) -> Result<()> {
        if d.cache.is_full_of_changes() && d.cache.state(key) != Some(State::Dirty) {
            if d.commit.is_none() {
                self.begin(d);
            }
            if d.cache.is_full_of_changes() {
                return Err(Error::Wait);
            }
        }
        self.admit(d)?;
        let (_, file) = self.stored(d, fd)?;
        let place = index::get(&file.map, key.1 as usize)
            .copied()
            .unwrap_or(HOLE);
        let more = match d.cache.state(key) {
            Some(State::Loading(_)) if !whole => return Err(Error::Wait),
            None if !whole && place != HOLE => {
                d.fetch(key, file, 1);
                return Err(Error::Wait);
            }
            None | Some(State::Writing) => true,
            Some(_) => false,
        };
        match more && !d.cache.make_room() {
            true => Err(Error::Wait),
            false => Ok(()),
        }
    }

    /// [`write_with`](Self::write_with) of a volume's file.
    pub(crate) fn write_stored(
        &mut self,
        fd: Fd,
        at: u64,
        len: usize,
        fill: impl FnOnce(&mut [u8]) -> bool,
    ) -> Result<Option<usize>> {
        self.with_disk(|t, d| {
            let (ino, file) = t.stored(d, fd)?;
            let most = u64::from(d.shape.blocks) * BLOCK as u64;
            let off = (at % BLOCK as u64) as usize;
            let n = (BLOCK - off).min(len);
            let end = at
                .checked_add(n as u64)
                .filter(|&end| end <= most)
                .ok_or(Error::NoSpace)?;
            if n == 0 {
                return Ok(Some(0));
            }
            let block = (at / BLOCK as u64) as usize;
            let more = (block + 1).saturating_sub(file.map.len());
            if more > (d.shape.blocks - d.span) as usize {
                return Err(Error::NoSpace);
            }
            let key = (ino, block as u32);
            let whole = off == 0 && end >= file.size.min(at + BLOCK as u64);
            t.admit_write(d, fd, key, whole)?;
            if !d.cache.write(key, |b| fill(&mut b[off..off + n])) {
                return Ok(None);
            }
            let (_, file) = t.stored(d, fd)?;
            grow(&mut file.map, block + 1);
            d.span += more as u32;
            file.size = file.size.max(end);
            d.changed(ino, HOLE);
            Ok(Some(n))
        })
        .unwrap_or(Err(Error::Io))
    }

    /// [`truncate`](Self::truncate) of a volume's file.
    pub(crate) fn truncate_stored(&mut self, fd: Fd, size: u64) -> Result<()> {
        if self.desc(fd)?.flags & 3 == 0 {
            return Err(Error::Invalid);
        }
        self.with_disk(|t, d| {
            let (ino, _) = t.stored(d, fd)?;
            if size > u64::from(d.shape.blocks) * BLOCK as u64 {
                return Err(Error::TooBig);
            }
            t.admit(d)?;
            let (_, file) = t.stored(d, fd)?;
            let blocks = size.div_ceil(BLOCK as u64) as usize;
            // Bytes past the new end of its last block must read as zero
            // later.
            let keep = (size % BLOCK as u64) as usize;
            if keep != 0 && size < file.size && blocks <= file.map.len() {
                let key = (ino, blocks as u32 - 1);
                let hole = file.map[blocks - 1] == HOLE && d.cache.state(key).is_none();
                if !hole {
                    t.admit_write(d, fd, key, false)?;
                    d.cache.write(key, |b| {
                        b[keep..].fill(0);
                        true
                    });
                }
            }
            let (_, file) = t.stored(d, fd)?;
            d.cut(ino, file, blocks);
            file.size = size;
            d.changed(ino, blocks as u32);
            Ok(())
        })
        .unwrap_or(Err(Error::Io))
    }

    /// Node `ino`, which nothing names or has open, is gone.
    pub(crate) fn free_stored(&mut self, ino: Ino) {
        self.with_disk(|t, d| match &mut t.inode_mut(ino).node {
            Node::Stored(file) => d.free(ino, Some(file)),
            _ => d.free(ino, None),
        });
    }

    /// Empties stored file `ino`, just opened with `O_TRUNC`.
    pub(crate) fn empty_stored(&mut self, ino: Ino) {
        self.with_disk(|t, d| {
            if let Node::Stored(file) = &mut t.inode_mut(ino).node {
                d.cut(ino, file, 0);
                file.size = 0;
                d.changed(ino, 0);
            }
        });
    }

    /// Begins a commit of the changes there are, or what comes before the
    /// first one.
    fn begin(&mut self, d: &mut Disk) {
        if d.again.is_some() {
            d.writes_again = true;
            return;
        }
        d.number += 1;
        d.since = None;
        d.wanted = false;
        d.changes = 0;
        // Each changed block gets its place.
        let mut data: Vec<Changed> = Vec::new();
        d.cache.begin(|key, block| {
            data.push(Changed {
                key,
                place: HOLE,
                data: Some(block.clone()),
                sum: 0,
                named: false,
            });
        });
        for changed in &mut data {
            let (ino, block) = changed.key;
            let inode = self.inode_mut(ino);
            changed.named = inode.links > 0;
            let (Some(place), Node::Stored(file)) = (d.place(), &mut inode.node) else {
                // Never: files span fewer blocks than the data has, by more
                // than one commit takes.
                d.failed = true;
                return;
            };
            changed.place = place;
            let old = core::mem::replace(&mut file.map[block as usize], place);
            if old != HOLE {
                d.freed.add(old);
            }
        }
        for (used, freed) in d.used.0.iter_mut().zip(&mut d.freed.0) {
            *used &= !core::mem::take(freed);
        }

        // The record's changes but its runs of blocks, in the order that
        // makes each of them valid.
        let names = core::mem::take(&mut d.names);
        let now: Vec<Option<NodeId>> = names
            .keys()
            .map(|((dir, made), name)| {
                let dir_now = self.inodes.get(*dir as usize)?.as_deref()?;
                let Node::Dir { entries, .. } = &dir_now.node else {
                    return None;
                };
                let same = d.made[*dir as usize] == *made;
                let ino = *entries.get(&name[..]).filter(|_| same)?;
                Some(d.id_of(ino))
            })
            .collect();
        let old: BTreeSet<NodeId> = names.values().flatten().copied().collect();
        let new: BTreeSet<NodeId> = now.iter().flatten().copied().collect();
        let files = core::mem::take(&mut d.files);
        let mut bytes = data.len() * (format::RUN + 4);
        let mut changes: Vec<Change<'_>> = Vec::new();
        for (((dir, _), name), was) in &names {
            if was.is_some() {
                changes.push(Change::Unname { dir: *dir, name });
            }
        }
        changes.extend(old.difference(&new).map(|&(ino, _)| Change::Free { ino }));
        changes.extend(new.difference(&old).map(|&(ino, made)| Change::Make {
            ino,
            dir: matches!(self.inode(ino).node, Node::Dir { .. }),
            made,
        }));
        for (((dir, _), name), now) in names.keys().zip(&now) {
            if let Some((ino, _)) = *now {
                changes.push(Change::Name {
                    dir: *dir,
                    ino,
                    name,
                });
            }
        }
        for (&ino, &cut) in &files {
            let inode = self.inode(ino);
            let Node::Stored(file) = &inode.node else {
                continue;
            };
            if inode.links == 0 {
                continue;
            }
            if cut != HOLE {
                changes.push(Change::Size {
                    ino,
                    size: u64::from(cut) * BLOCK as u64,
                });
            }
            changes.push(Change::Size {
                ino,
                size: file.size,
            });
        }
        bytes += changes.iter().map(Change::len).sum::<usize>();

        let fits = d.log_end + format::blocks_for(bytes) <= d.shape.log();
        let (generation, log_at, chain, rest) = match fits {
            true => (d.generation, d.log_end, d.chain, Rest::Runs(0)),
            false => (d.generation + 1, 0, 0, Rest::Tree(Cursor::default())),
        };
        let log = Log::new(d.crc, &d.id, generation);
        let mut writer = Writer::new(log, d.number, chain);
        let mut ready = VecDeque::new();
        if fits {
            for c in changes {
                writer.push(c, &mut |b| queue(&mut ready, b));
            }
        }
        d.commit = Some(Commit {
            data,
            sent: 0,
            writer: Some(writer),
            ready,
            log_at,
            chain,
            rest,
            writes: 0,
            end: End::Flush,
        });
    }

    /// [`Volume::next`](crate::Volume::next).
    pub(crate) fn next_request(&mut self, now: u64) -> Option<Request> {
        self.with_disk(|t, d| {
            if d.failed || d.flying.len() >= FLYING_MAX {
                return None;
            }
            if d.commit.is_none() && (d.wanted || d.has_changes()) {
                let since = *d.since.get_or_insert(now);
                if d.wanted
                    || d.changes >= CHANGES_MAX
                    || d.cache.is_full_of_changes()
                    || now.saturating_sub(since) >= COMMIT_MS
                {
                    t.begin(d);
                }
            }
            let is_read = |f: &&Flying| matches!(f, Flying::Read(_));
            if (!d.is_committing() || d.flying.values().filter(is_read).count() < READS_MAX)
                && let Some((tag, read)) = d.reads.pop_front()
            {
                d.flying.insert(tag, Flying::Read(read));
                let op = Op::Read {
                    at: d.start + d.room.data_at() + u64::from(read.place),
                    blocks: read.count as usize,
                };
                return Some(Request { tag, op });
            }
            match &mut d.again {
                Some(again) if d.writes_again => {
                    let op = again.next()?;
                    d.send(Flying::Again, op)
                }
                _ => d.commit_request(t),
            }
        })?
    }

    /// [`Volume::done`](crate::Volume::done).
    pub(crate) fn request_done(
        &mut self,
        tag: u32,
        ok: bool,
        read: impl FnMut(usize, &mut Block),
    ) -> core::result::Result<(), &'static str> {
        match self.disk_mut() {
            Some(d) => d.done(tag, ok, read),
            None => Ok(()),
        }
    }

    /// Whether a volume on disk has something to ask for or to begin that
    /// [`Volume::next`](crate::Volume::next) has not seen: for the lock to
    /// look at after each call.
    pub fn wants_disk(&self) -> bool {
        self.disk().is_some_and(|d| {
            let begins = d.wanted || d.commit.is_some() || d.since.is_none() && d.has_changes();
            !d.failed && (begins || !d.reads.is_empty())
        })
    }

    /// [`Volume::due`](crate::Volume::due).
    pub(crate) fn due(&self, now: u64) -> Option<u64> {
        let d = self.disk().filter(|d| !d.failed)?;
        if d.is_committing() || d.wanted {
            return Some(0);
        }
        d.has_changes().then(|| match d.since {
            Some(since) => (since + COMMIT_MS).saturating_sub(now),
            None => 0,
        })
    }

    /// [`Volume::used`](crate::Volume::used).
    pub(crate) fn used(&self) -> Option<(u32, u32)> {
        let nodes = |d: &Disk| (self.inodes.len() - d.numbers.len()) as u32;
        self.disk().map(|d| (d.span, nodes(d)))
    }

    /// [`Volume::held`](crate::Volume::held).
    pub fn held(&self) -> u64 {
        let Some(d) = self.disk() else { return 0 };
        let nodes = self.inodes.len() - d.numbers.len();
        let bytes = d.cache.held() * BLOCK
            + d.span as usize * size_of::<u32>()
            + nodes * size_of::<Inode>();
        bytes as u64
    }

    /// `Io` if these tables' disk failed: so does every call on them then.
    pub(crate) fn disk_works(&self) -> Result<()> {
        self.disk().map_or(Ok(()), Disk::works)
    }

    /// [`Volume::sync`](crate::Volume::sync); without `ask`, the commit that
    /// holds every change so far, which nothing is asked for.
    pub(crate) fn sync_disk(&mut self, ask: bool) -> u64 {
        let Some(d) = self.disk_mut() else {
            return 0;
        };
        // The last commit may not be as durable as it looks.
        match d.has_changes() || ask && d.again.is_some() {
            true => {
                d.wanted |= ask;
                d.number + 1
            }
            false => d.number,
        }
    }

    /// [`Volume::finish`](crate::Volume::finish).
    pub(crate) fn finish(&mut self) -> u64 {
        let changed = self.disk().is_some_and(Disk::has_changes);
        self.sync_disk(changed)
    }

    /// [`Volume::grow`](crate::Volume::grow).
    pub(crate) fn grow_disk(&mut self, more: &mut Growth) -> bool {
        self.disk_mut().is_some_and(|d| d.grow(more))
    }

    pub(crate) fn is_committing(&self) -> bool {
        self.disk().is_some_and(|d| d.is_committing() && !d.failed)
    }

    pub(crate) fn last(&self) -> Option<Last> {
        let d = self.disk()?;
        if !d.failed {
            return d.last.filter(|_| d.again.is_some());
        }
        if d.again.is_some() {
            return Some(d.last.unwrap_or(Last::UNKNOWN));
        }
        let flushed = match &d.commit {
            Some(c) if c.end != End::Flush => d.number,
            _ => d.durable,
        };
        Some(Last {
            durable: d.durable,
            flushed,
        })
    }

    pub(crate) fn durable(&self) -> u64 {
        self.disk().map_or(0, |d| d.durable)
    }

    /// Leaves no free place on disk, which no call can do, for tests.
    #[cfg(test)]
    pub(crate) fn take_all_places(&mut self) {
        self.disk_mut().unwrap().used.0.fill(!0);
    }

    /// Blocks the volume's cache holds, for tests.
    #[cfg(test)]
    pub(crate) fn cached(&self) -> usize {
        self.disk().map_or(0, |d| d.cache.held())
    }
}
