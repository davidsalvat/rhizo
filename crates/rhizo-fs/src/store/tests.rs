//! Volumes on a simulated disk that answers in any order and loses power
//! at any request, keeping any sectors of the writes not flushed.

use super::attach::{Attach, Last, TOUCHED_MAX, TableError};
use super::commit::COMMIT_MS;
use super::format::{
    CACHE_MIN, Change, Checksum, Entry, FILES_MAX, Log, Refused, Shape, TABLE, Table, Writer,
    header,
};
use super::*;
use crate::{Error, Fs, Lock, OpenFlags, Tables, Volume};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::sync::Mutex;

mod grow;

type Block = [u8; BLOCK];

/// CRC-32C, from a table.
fn crc(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0; 256];
        let mut i = 0;
        while i < 256 {
            let (mut c, mut k) = (i as u32, 0);
            while k < 8 {
                c = c >> 1 ^ (0x82f6_3b78 & (c & 1).wrapping_neg());
                k += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    !bytes
        .iter()
        .fold(!0u32, |c, &b| c >> 8 ^ TABLE[(c as u8 ^ b) as usize])
}
const CRC: Checksum = crc;

/// Yes and no, by `seed`; the first two seeds are always no, always yes.
fn coin(seed: u64) -> impl FnMut() -> bool {
    let mut state = seed;
    move || {
        state = state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        match seed {
            0 => false,
            1 => true,
            _ => state >> 63 == 1,
        }
    }
}

struct Alone(Mutex<Tables>);

impl Lock for Alone {
    fn with(&self, f: &mut dyn FnMut(&mut Tables)) {
        f(&mut self.0.lock().unwrap());
    }
}

const BLOCKS: u64 = 1 << 16;

/// A disk: what a power loss keeps, and the writes since the last flush.
#[derive(Clone, Default)]
struct Disk {
    kept: BTreeMap<u64, Block>,
    /// Each with its request, `None` once that was answered.
    recent: Vec<(Option<u32>, u64, Block)>,
    /// What a flush that failed did not write: reads show it, and no later
    /// flush writes it.
    shown: BTreeMap<u64, Block>,
}

impl Disk {
    fn read(&self, at: u64) -> Block {
        assert!(at < BLOCKS);
        let recent = self.recent.iter().rev().find(|w| w.1 == at).map(|w| w.2);
        recent
            .or_else(|| self.shown.get(&at).copied())
            .or_else(|| self.kept.get(&at).copied())
            .unwrap_or([0; BLOCK])
    }

    /// Request `tag` arrives: its writes may be on disk from now on.
    fn arrive(&mut self, tag: u32, op: &Op) {
        if let Op::Write { at, data } = op {
            assert!(data.len() <= REQUEST_MAX && !data.is_empty());
            let writes = (*at..).zip(data).map(|(at, b)| (Some(tag), at, **b));
            self.recent.extend(writes);
        }
    }

    fn answer(&mut self, tag: u32) {
        for w in &mut self.recent {
            if w.0 == Some(tag) {
                w.0 = None;
            }
        }
    }

    /// Everything answered before is durable.
    fn flush(&mut self) {
        let (now, later) = self.recent.drain(..).partition(|w| w.0.is_none());
        self.recent = later;
        let now: Vec<(Option<u32>, u64, Block)> = now;
        for (_, at, b) in now {
            self.shown.remove(&at);
            self.kept.insert(at, b);
        }
    }

    /// A flush fails: of the sectors it was to write only those `keep` says
    /// are on disk, though all look written.
    fn fail(&mut self, keep: impl FnMut() -> bool) {
        let shown: Vec<_> = self.recent.iter().map(|&(_, at, b)| (at, b)).collect();
        self.write_some(keep);
        self.shown.extend(shown);
    }

    /// The power goes: of the writes not flushed, the sectors `keep` says
    /// stay.
    fn cut(&mut self, keep: impl FnMut() -> bool) {
        self.shown.clear();
        self.write_some(keep);
    }

    fn write_some(&mut self, mut keep: impl FnMut() -> bool) {
        for (_, at, b) in std::mem::take(&mut self.recent) {
            let old = self.kept.entry(at).or_insert([0; BLOCK]);
            for (old, new) in old.chunks_exact_mut(512).zip(b.chunks_exact(512)) {
                if keep() {
                    old.copy_from_slice(new);
                }
            }
        }
    }

    /// Runs `ops` one after another, at most `steps` of them; the last one
    /// is only sent.
    fn run(&mut self, ops: &[Op], steps: usize) {
        for (i, op) in ops.iter().enumerate().take(steps) {
            self.arrive(i as u32, op);
            if i + 1 == steps {
                return;
            }
            match op {
                Op::Flush => self.flush(),
                _ => self.answer(i as u32),
            }
        }
    }

    fn table(&self) -> Result<Option<Table>, Refused> {
        let blocks = [0, 1, 2, 3].map(|at| self.read(at));
        Table::decode(blocks.each_ref(), BLOCKS, CRC)
    }
}

const SMALL: Shape = Shape {
    blocks: 40,
    files: 12,
    cache: CACHE_MIN,
};

/// A disk with one volume of `shape`, and its entry.
fn made(shape: Shape) -> (Disk, Entry) {
    let (disk, table) = made_with_room(shape, shape);
    (disk, table.volumes[0].clone())
}

/// A disk with one volume of `shape` that can grow to `room`, and its table.
fn made_with_room(shape: Shape, room: Shape) -> (Disk, Table) {
    let mut disk = Disk::default();
    let first = Table::first([7; 16]);
    disk.run(&first.write(CRC), usize::MAX);
    let made = first.create(b"data", [1; 16], (shape, room), BLOCKS, CRC);
    let (table, ops) = made.unwrap();
    disk.run(&ops, usize::MAX);
    assert_eq!(disk.table(), Ok(Some(table.clone())));
    (disk, table)
}

fn attach(disk: &Disk, entry: &Entry) -> Result<(Volume, Option<u64>), Refused> {
    attach_again(disk, entry, None)
}

fn attach_again(
    disk: &Disk,
    entry: &Entry,
    last: Option<Last>,
) -> Result<(Volume, Option<u64>), Refused> {
    let mut a = Attach::new(entry.clone(), last, CRC);
    while let Some((at, blocks)) = a.next() {
        assert!((1..=REQUEST_MAX).contains(&blocks));
        a.done(|i, b| *b = disk.read(at + i as u64))?;
    }
    let dropped = a.dropped();
    let volume = a.finish(|t| Box::new(Alone(Mutex::new(t))));
    Ok((volume.expect("read"), dropped))
}

/// A cell with the volume at `/v`, and the requests in flight.
struct Machine {
    disk: Disk,
    volume: Volume,
    fs: Fs,
    flying: Vec<Request>,
    now: u64,
}

impl Machine {
    fn new(disk: Disk, entry: &Entry) -> Self {
        Self::again(disk, entry, None)
    }

    /// One whose volume has written its last commit again, as it does
    /// before the first new one.
    fn started(disk: Disk, entry: &Entry) -> Self {
        let mut m = Self::new(disk, entry);
        m.sync();
        m
    }

    fn again(disk: Disk, entry: &Entry, last: Option<Last>) -> Self {
        let (volume, _) = attach_again(&disk, entry, last).expect("attaches");
        let mut fs = Fs::new();
        fs.mount_live(b"/v", &volume, true).unwrap();
        Self {
            disk,
            volume,
            fs,
            flying: Vec::new(),
            now: 0,
        }
    }

    /// The next request to be answered fails, and the volume with it; the
    /// others end as they would. What the disk was to write is as after a
    /// failed flush. Gives what attaching the volume again needs.
    fn fail(&mut self, which: usize, keep: impl FnMut() -> bool) -> Option<Last> {
        self.send();
        if self.flying.is_empty() {
            return None;
        }
        let r = self.flying.swap_remove(which % self.flying.len());
        self.disk.fail(keep);
        self.volume
            .done(r.tag, false, |_, _| unreachable!())
            .unwrap();
        for r in std::mem::take(&mut self.flying) {
            self.volume.done(r.tag, true, |_, _| ()).unwrap();
        }
        assert!(self.volume.next(self.now).is_none());
        Some(self.volume.last().expect("it failed"))
    }

    /// Sends what the volume asks for.
    fn send(&mut self) {
        loop {
            match self.volume.next(self.now) {
                Some(r) => {
                    self.disk.arrive(r.tag, &r.op);
                    self.flying.push(r);
                    assert!(self.flying.len() <= 8);
                }
                None if self.flying.is_empty() && self.volume.is_committing() => {}
                None => break,
            }
        }
        let held = self.volume.with(|t| t.cached());
        assert!(held <= CACHE_MIN as usize, "{held} blocks in the cache");
    }

    /// Answers one request in flight; whether there was one.
    fn answer(&mut self, which: usize) -> bool {
        self.send();
        if self.flying.is_empty() {
            return false;
        }
        let r = self.flying.swap_remove(which % self.flying.len());
        match r.op {
            Op::Read { at, .. } => {
                let disk = &self.disk;
                self.volume
                    .done(r.tag, true, |i, b| *b = disk.read(at + i as u64))
                    .unwrap();
            }
            Op::Write { .. } => {
                self.disk.answer(r.tag);
                self.volume
                    .done(r.tag, true, |_, _| unreachable!())
                    .unwrap();
            }
            Op::Flush => {
                self.disk.flush();
                self.volume
                    .done(r.tag, true, |_, _| unreachable!())
                    .unwrap();
            }
        }
        self.send();
        true
    }

    /// Makes `call` until it does not wait.
    fn call<T>(&mut self, mut call: impl FnMut(&mut Fs) -> crate::Result<T>) -> crate::Result<T> {
        for i in 0..10_000 {
            match call(&mut self.fs) {
                Err(Error::Wait) => assert!(self.answer(i * 7), "a wait for nothing"),
                out => return out,
            }
        }
        panic!("waits forever")
    }

    fn sync(&mut self) {
        let commit = self.volume.sync().unwrap();
        while self.volume.durable().unwrap() < commit {
            assert!(self.answer(3), "a commit that never ends");
        }
    }

    fn open(&mut self, path: &str, flags: OpenFlags) -> crate::Result<u32> {
        self.call(|fs| fs.open(None, path.as_bytes(), flags, 2))
    }

    /// Writes all of `data`, a block at a time; `each` after each.
    fn write(&mut self, fd: u32, at: u64, data: &[u8]) -> crate::Result<()> {
        let mut done = 0;
        while done < data.len() {
            let src = &data[done..];
            done += self
                .call(|fs| {
                    fs.write_with(fd, at + done as u64, src.len(), |b| {
                        b.copy_from_slice(&src[..b.len()]);
                        true
                    })
                })?
                .unwrap();
        }
        Ok(())
    }

    fn read(&mut self, fd: u32) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let at = out.len() as u64;
            let mut got = Vec::new();
            let n = self.call(|fs| {
                fs.read_with(fd, at, 1 << 20, |b| {
                    got = b.to_vec();
                    true
                })
            });
            if n.unwrap() == Some(0) {
                return out;
            }
            out.extend(got);
        }
    }

    /// Every file and directory under `/v`, with the files' contents.
    fn dump(&mut self) -> Dump {
        let mut out = Dump::new();
        let mut dirs = vec![String::from("/v")];
        while let Some(dir) = dirs.pop() {
            for (name, kind) in list(&mut self.fs, &dir) {
                let path = format!("{dir}/{name}");
                if kind == crate::Kind::Dir {
                    out.insert(path.clone(), None);
                    dirs.push(path);
                } else {
                    let fd = self.open(&path, READ).unwrap();
                    out.insert(path, Some(self.read(fd)));
                    self.fs.close(fd).unwrap();
                }
            }
        }
        out
    }
}

type Dump = BTreeMap<String, Option<Vec<u8>>>;

const READ: OpenFlags = OpenFlags {
    read: true,
    write: false,
    create: false,
    exclusive: false,
    truncate: false,
    append: false,
    directory: false,
    nofollow: false,
};
const CREATE: OpenFlags = OpenFlags {
    write: true,
    create: true,
    ..READ
};

fn list(fs: &mut Fs, dir: &str) -> Vec<(String, crate::Kind)> {
    let fd = fs.open(None, dir.as_bytes(), READ, 0).unwrap();
    let mut out = Vec::new();
    fs.read_dir(fd, |e| {
        out.push((String::from_utf8(e.name.clone()).unwrap(), e.kind));
        true
    })
    .unwrap();
    fs.close(fd).unwrap();
    out.retain(|(name, _)| name != "." && name != "..");
    out
}

/// The same tree in memory.
fn dump_memory(fs: &mut Fs) -> Dump {
    let mut out = Dump::new();
    let mut dirs = vec![String::from("/v")];
    while let Some(dir) = dirs.pop() {
        for (name, kind) in list(fs, &dir) {
            let path = format!("{dir}/{name}");
            if kind == crate::Kind::Dir {
                out.insert(path.clone(), None);
                dirs.push(path);
            } else {
                let fd = fs.open(None, path.as_bytes(), READ, 0).unwrap();
                let mut data = vec![0; fs.fstat(fd).unwrap().unwrap().size as usize];
                fs.read(fd, &mut data, Some(0)).unwrap();
                fs.close(fd).unwrap();
                out.insert(path, Some(data));
            }
        }
    }
    out
}

fn memory_of(dump: &Dump) -> Fs {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/v").unwrap();
    for (path, file) in dump {
        match file {
            None => fs.mkdir(None, path.as_bytes()).unwrap(),
            Some(data) => fs.put_file(path.as_bytes(), data).unwrap(),
        }
    }
    fs
}

fn pattern(seed: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| (i / 5) as u8 ^ seed | 1).collect()
}

#[derive(Debug, Clone)]
enum Step {
    Write(usize, u16, u16, u8),
    Truncate(usize, u16),
    Empty(usize),
    Mkdir(usize),
    Unlink(usize, bool),
    Rename(usize, usize),
    /// Opens a file and keeps it open; what follows writes to it, though it
    /// may have no name any more.
    Hold(usize),
    WriteHeld(u16, u16, u8),
    Sync,
    Answer(usize),
    Later,
}

/// Few enough names for the volume's files, and few enough blocks.
const PATHS: [&str; 7] = ["a", "b", "c", "d", "a/x", "b/x", "c/x"];

fn path(i: usize) -> String {
    format!("/v/{}", PATHS[i])
}

fn any_step() -> impl Strategy<Value = Step> {
    let p = 0..PATHS.len();
    prop_oneof![
        5 => (p.clone(), 0u16..9000, 0u16..9000, any::<u8>())
            .prop_map(|(p, at, len, s)| Step::Write(p, at, len, s)),
        2 => (p.clone(), 0u16..15000).prop_map(|(p, n)| Step::Truncate(p, n)),
        1 => p.clone().prop_map(Step::Empty),
        2 => p.clone().prop_map(Step::Mkdir),
        3 => (p.clone(), any::<bool>()).prop_map(|(p, d)| Step::Unlink(p, d)),
        4 => (p.clone(), p.clone()).prop_map(|(p, q)| Step::Rename(p, q)),
        1 => p.prop_map(Step::Hold),
        1 => (0u16..9000, 0u16..9000, any::<u8>())
            .prop_map(|(at, len, s)| Step::WriteHeld(at, len, s)),
        3 => Just(Step::Sync),
        8 => any::<usize>().prop_map(Step::Answer),
        1 => Just(Step::Later),
    ]
}

/// A machine beside the same files in memory, and every state they had.
struct Both {
    m: Machine,
    memory: Fs,
    held: Option<(u32, u32)>,
    states: Vec<Dump>,
    /// The commits asked for, each with the state it must hold.
    asked: Vec<(u64, usize)>,
}

impl Both {
    /// `states` are those a power loss could leave already.
    fn new(mut m: Machine, mut states: Vec<Dump>) -> Self {
        let state = m.dump();
        states.push(state.clone());
        Self {
            m,
            memory: memory_of(&state),
            held: None,
            states,
            asked: Vec::new(),
        }
    }

    fn write(&mut self, (a, b): (u32, u32), at: u64, data: &[u8]) {
        let mut done = 0;
        while done < data.len() {
            // One state for each block: a commit may fall between them.
            let at = at + done as u64;
            let n = (BLOCK - at as usize % BLOCK).min(data.len() - done);
            let part = &data[done..done + n];
            self.m.write(a, at, part).unwrap();
            assert_eq!(self.memory.write(b, part, Some(at)), Ok(n));
            self.states.push(dump_memory(&mut self.memory));
            done += n;
        }
    }

    fn open(&mut self, p: usize, flags: OpenFlags) -> Option<(u32, u32)> {
        let a = self.m.open(&path(p), flags);
        let b = self.memory.open(None, path(p).as_bytes(), flags, 2);
        assert_eq!(a.is_ok(), b.is_ok(), "{a:?} {b:?}");
        self.states.push(dump_memory(&mut self.memory));
        a.ok().zip(b.ok())
    }

    fn close(&mut self, (a, b): (u32, u32)) {
        self.m.fs.close(a).unwrap();
        self.memory.close(b).unwrap();
    }

    fn step(&mut self, step: &Step) {
        match *step {
            Step::Write(p, at, len, seed) => {
                if let Some(fds) = self.open(p, CREATE) {
                    self.write(fds, at.into(), &pattern(seed, len.into()));
                    self.close(fds);
                }
            }
            Step::Truncate(p, size) => {
                let flags = OpenFlags {
                    create: false,
                    ..CREATE
                };
                if let Some(fds) = self.open(p, flags) {
                    self.m.call(|fs| fs.truncate(fds.0, size.into())).unwrap();
                    self.memory.truncate(fds.1, size.into()).unwrap();
                    self.close(fds);
                }
            }
            Step::Empty(p) => {
                let flags = OpenFlags {
                    truncate: true,
                    ..CREATE
                };
                if let Some(fds) = self.open(p, flags) {
                    self.close(fds);
                }
            }
            Step::Mkdir(p) => {
                let a = self.m.call(|fs| fs.mkdir(None, path(p).as_bytes()));
                assert_eq!(a, self.memory.mkdir(None, path(p).as_bytes()));
            }
            Step::Unlink(p, dir) => {
                let a = self.m.call(|fs| fs.unlink(None, path(p).as_bytes(), dir));
                assert_eq!(a, self.memory.unlink(None, path(p).as_bytes(), dir));
            }
            Step::Rename(p, q) => {
                let (p, q) = (path(p), path(q));
                let (p, q) = (p.as_bytes(), q.as_bytes());
                let a = self.m.call(|fs| fs.rename(None, p, None, q));
                assert_eq!(a, self.memory.rename(None, p, None, q));
            }
            Step::Hold(p) => {
                if let Some(old) = self.held.take() {
                    self.close(old);
                }
                self.held = self.open(p, CREATE);
            }
            Step::WriteHeld(at, len, seed) => {
                if let Some(fds) = self.held {
                    self.write(fds, at.into(), &pattern(seed, len.into()));
                    let (_, size) = self.memory.file(fds.1).unwrap();
                    let mut want = vec![0; size as usize];
                    self.memory.read(fds.1, &mut want, Some(0)).unwrap();
                    assert!(self.m.read(fds.0) == want, "the open file differs");
                }
            }
            Step::Sync => {
                let commit = self.m.volume.sync().unwrap();
                self.asked.push((commit, self.states.len() - 1));
            }
            Step::Answer(which) => {
                self.m.answer(which);
            }
            Step::Later => self.m.now += COMMIT_MS,
        }
        self.states.push(dump_memory(&mut self.memory));
    }

    /// The oldest state a power loss may leave.
    fn acknowledged(&self) -> usize {
        let durable = self.m.volume.durable().unwrap();
        let states = self.asked.iter().filter(|a| a.0 <= durable).map(|a| a.1);
        states.max().unwrap_or(0)
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// The power goes at any request and any subset of the writes not
    /// flushed is kept, several times on one disk, whose logs are so short
    /// that most rounds change from one to the other: each time the volume
    /// is as it was at one moment, no earlier than the last `sync` that
    /// ended.
    #[test]
    fn a_power_cut_leaves_one_commit_whole(
        rounds in prop::collection::vec(
            (prop::collection::vec(any_step(), 1..40), any::<u64>()), 1..5)
    ) {
        let (mut disk, entry) = made(SMALL);
        for (steps, keep) in rounds {
            let mut both = Both::new(Machine::new(disk, &entry), Vec::new());
            for step in &steps {
                both.step(step);
                let now = both.states.last().unwrap();
                prop_assert_eq!(&both.m.dump(), now);
            }
            let from = both.acknowledged();
            disk = both.m.disk;
            disk.cut(coin(keep));
            // Attaching writes nothing, so a cut there changes nothing.
            let before = disk.kept.clone();
            let mut m = Machine::new(disk, &entry);
            let found = m.dump();
            prop_assert!(both.states[from..].contains(&found), "{:?}", found);
            disk = m.disk;
            prop_assert!(disk.kept == before && disk.recent.is_empty());
        }
    }

    /// The disk fails any request, and shows blocks of the flush it failed
    /// that it does not keep; the volume is attached again, by the same
    /// kernel or by one that knows nothing of it, and goes on, or the power
    /// goes. No commit that was acknowledged is ever missing, and
    /// the volume is never refused.
    #[test]
    fn a_failed_flush_loses_nothing_acknowledged(
        rounds in prop::collection::vec(
            (prop::collection::vec(any_step(), 1..30), any::<u64>(), 0usize..6), 1..8)
    ) {
        let (disk, entry) = made(SMALL);
        let mut both = Both::new(Machine::new(disk, &entry), Vec::new());
        for (steps, keep, how) in rounds {
            for step in &steps {
                both.step(step);
            }
            let mut from = both.acknowledged();
            let last = match how {
                0 => None,
                _ => {
                    both.m.volume.sync().unwrap();
                    // As far as its header, at times.
                    for _ in 0..keep % 48 {
                        both.m.answer(keep as usize);
                    }
                    from = both.acknowledged();
                    both.m.fail(keep as usize, coin(keep))
                }
            };
            let mut disk = both.m.disk;
            if last.is_none() {
                disk.cut(coin(keep));
            }
            let known = last.filter(|_| how < 4);
            let mut m = Machine::again(disk, &entry, known);
            let found = m.dump();
            let at = both.states[from..].iter().position(|s| *s == found);
            prop_assert!(at.is_some(), "{:?}", found);
            // A power loss before the next commit may leave an older one.
            let states = match last {
                Some(_) => both.states[from..].to_vec(),
                None => Vec::new(),
            };
            both = Both::new(m, states);
        }
    }

    /// A volume larger than its cache holds what was written, in any order,
    /// before and after it is attached again, never more in memory than its
    /// cache.
    #[test]
    fn a_volume_larger_than_its_cache(
        writes in prop::collection::vec((0u32..900, 1usize..60, any::<u8>(), 0usize..5), 1..25)
    ) {
        let shape = Shape { blocks: 1000, files: 4, cache: CACHE_MIN };
        let (disk, entry) = made(shape);
        let mut m = Machine::new(disk, &entry);
        let mut want = vec![0; 0];
        let fd = m.open("/v/f", CREATE).unwrap();
        for (block, blocks, seed, cut) in writes {
            let at = block as usize * BLOCK + cut * 700;
            let data = pattern(seed, blocks * BLOCK - cut * 300);
            m.write(fd, at as u64, &data).unwrap();
            if want.len() < at + data.len() {
                want.resize(at + data.len(), 0);
            }
            want[at..at + data.len()].copy_from_slice(&data);
        }
        prop_assert!(m.read(fd) == want);
        prop_assert!(m.volume.held() <= shape.memory());
        m.sync();
        m.disk.cut(|| false);
        let mut m = Machine::new(m.disk, &entry);
        // No data yet, but the block map; then, but for holes, as much as
        // the cache takes.
        let blocks = want.len().div_ceil(BLOCK);
        let fresh = m.volume.held();
        prop_assert!((blocks * 4..BLOCK * 2).contains(&(fresh as usize)));
        let fd = m.open("/v/f", READ).unwrap();
        prop_assert!(m.read(fd) == want);
        let cached = blocks.min(shape.cache as usize) * BLOCK;
        let read = m.volume.held() - fresh;
        prop_assert!((BLOCK as u64..=cached as u64).contains(&read));
    }
}

#[test]
fn a_cut_while_a_volume_is_made_or_removed() {
    let first = Table::first([7; 16]);
    let mut empty = Disk::default();
    // The first table of all.
    let make = first.write(CRC);
    for steps in 1..=make.len() + 1 {
        for seed in 0..64 {
            let mut d = empty.clone();
            d.run(&make, steps);
            d.cut(coin(seed));
            let t = d.table().unwrap();
            assert!(t.as_ref() == Some(&first) || t.is_none() && steps <= make.len());
        }
    }
    empty.run(&first.write(CRC), usize::MAX);
    let (one, make) = first
        .create(b"a", [1; 16], (SMALL, SMALL), BLOCKS, CRC)
        .unwrap();
    let mut full = empty.clone();
    full.run(&make, usize::MAX);
    let (none, remove) = one.remove(b"a", CRC).unwrap();
    for (disk, old, new, ops) in [(&empty, &first, &one, make), (&full, &one, &none, remove)] {
        for steps in 1..=ops.len() + 1 {
            for seed in 0..64 {
                let mut d = disk.clone();
                d.run(&ops, steps);
                d.cut(coin(seed));
                let t = d.table().unwrap().unwrap();
                assert!(t == *old || t == *new);
                assert!(steps <= ops.len() || t == *new, "acknowledged");
                for v in &t.volumes {
                    let mut m = Machine::new(d.clone(), v);
                    assert!(m.dump().is_empty());
                }
            }
        }
    }
}

/// The host shows a table it has not on disk: a volume used by it must not
/// go with it.
#[test]
fn a_table_whose_flush_failed_is_durable_before_it_is_used() {
    let (disk, _) = made(SMALL);
    let one = disk.table().unwrap().unwrap();
    let (two, ops) = one
        .create(b"new", [2; 16], (SMALL, SMALL), BLOCKS, CRC)
        .unwrap();
    let mut after = [0, 0];
    for failed in (0..ops.len()).filter(|&i| matches!(ops[i], Op::Flush)) {
        for seed in 0..64 {
            let mut d = disk.clone();
            d.run(&ops[..failed], usize::MAX);
            d.fail(coin(seed));
            // The same kernel, or one started since.
            let blocks = [0, 1, 2, 3].map(|at| d.read(at));
            let opened = Table::open(blocks.each_ref(), BLOCKS, CRC).unwrap();
            let (shown, again) = opened.expect("a store");
            assert!(shown == one || shown == two);
            for steps in 1..=again.len() {
                let mut d = d.clone();
                d.run(&again, steps);
                d.cut(coin(seed));
                let t = d.table().unwrap().unwrap();
                assert!(t == one || t == two, "cut while it is written");
            }
            d.run(&again, usize::MAX);
            after[usize::from(shown == two)] += 1;
            let mut m = Machine::new(d, shown.volumes.last().unwrap());
            let fd = m.open("/v/f", CREATE).unwrap();
            m.write(fd, 0, b"kept").unwrap();
            m.sync();
            m.disk.cut(|| false);
            assert_eq!(m.disk.table(), Ok(Some(shown.clone())));
            let dump = Machine::new(m.disk, shown.volumes.last().unwrap()).dump();
            assert_eq!(dump["/v/f"], Some(b"kept".to_vec()));
        }
    }
    assert!(after[0] > 0 && after[1] > 0, "{after:?}");
}

/// A volume with room to grow: its parts are where its room says, it takes
/// no more than its size, and attaching it reads no more of its log.
#[test]
fn a_volume_with_room_keeps_to_its_size() {
    let room = Shape {
        blocks: 4000,
        files: 1000,
        ..SMALL
    };
    let (disk, t) = made_with_room(SMALL, room);
    let entry = &t.volumes[0];
    // The next volume goes after its room.
    let (two, _) = t
        .create(b"b", [2; 16], (SMALL, SMALL), BLOCKS, CRC)
        .unwrap();
    assert_eq!(two.volumes[1].start, entry.start + room.region());

    let mut m = Machine::new(disk, entry);
    let fd = m.open("/v/f", CREATE).unwrap();
    let full = pattern(5, SMALL.blocks as usize * BLOCK);
    for _ in 0..40 {
        m.write(fd, 0, &full).unwrap();
        m.sync();
    }
    let more = m.write(fd, full.len() as u64, b"x");
    assert_eq!(more, Err(Error::NoSpace));
    let used = [
        (0, 2),
        (room.log_at(0), SMALL.log()),
        (room.log_at(1), SMALL.log()),
        (room.data_at(), u64::from(SMALL.data())),
    ];
    for &at in m.disk.kept.keys().filter(|&&at| at >= entry.start) {
        let at = at - entry.start;
        let inside = used.iter().any(|&(from, n)| (from..from + n).contains(&at));
        assert!(inside, "block {at}");
    }
    let mut a = Attach::new(entry.clone(), None, CRC);
    let mut read = 0;
    while let Some((at, blocks)) = a.next() {
        read += blocks as u64;
        a.done(|i, b| *b = m.disk.read(at + i as u64)).unwrap();
    }
    assert!(read < 4 * SMALL.log(), "{read} blocks");
    assert_eq!(Machine::new(m.disk, entry).dump()["/v/f"], Some(full));
}

/// Design D2 of `grow-volumes`: four times the size within a quarter of the
/// largest hole, or the size; or what was asked for, or nothing.
#[test]
fn a_new_volume_gets_room_by_its_size_and_the_store() {
    let store = Table::first([7; 16]);
    let gib = |n: u64| (n << 30 >> 12) as u32;
    let disk = gib(16).into();
    let of = |blocks| Shape {
        blocks,
        files: 1024,
        cache: 1024,
    };
    let room = |blocks, most| store.room(of(blocks), most, disk);
    let near = |a: u32, b| (b - b / 30..=b).contains(&a);
    assert!(near(room(gib(1), None).blocks, gib(4)));
    assert!(room(gib(1), None).region() <= disk / 4);
    assert_eq!(room(256, None).blocks, 1024);
    assert_eq!(room(gib(4), None).blocks, gib(4));
    assert_eq!(room(gib(1), Some(gib(9))).blocks, gib(9));
    assert_eq!(room(gib(4), None).files, FILES_MAX);
    // Another like it fits, and is not kept out by room for more files.
    let add = |t: &Table, name: &[u8], blocks, most| {
        let room = t.room(of(blocks), most, disk);
        t.create(name, [1; 16], (of(blocks), room), disk, CRC)
    };
    for blocks in [gib(4), disk as u32 / 100 * 49] {
        let (one, _) = add(&store, b"a", blocks, None).unwrap();
        assert!(add(&one, b"b", blocks, None).is_ok(), "{blocks}");
    }
    let refused = |blocks, most| add(&store, b"a", blocks, most).unwrap_err();
    assert_eq!(refused(gib(1), Some(gib(16))), TableError::Full);
    assert_eq!(refused(gib(1), Some(gib(1) - 1)), TableError::Invalid);
    assert_eq!(refused(gib(1), Some(u32::MAX)), TableError::Invalid);
    assert_eq!(refused(0, None), TableError::Invalid);
    assert_eq!(refused(u32::MAX, None), TableError::Invalid);
}

#[test]
fn volumes_get_holes_and_never_what_was_there() {
    let shape = SMALL;
    let disk = TABLE as u64 + 3 * shape.region();
    let mut t = Table::first([7; 16]);
    let mut d = Disk::default();
    d.run(&t.write(CRC), usize::MAX);
    let add = |t: &Table, name: &[u8], id| t.create(name, [id; 16], (shape, shape), disk, CRC);
    for (id, name) in [b"a", b"b", b"c"].into_iter().enumerate() {
        let (next, ops) = add(&t, name, id as u8).unwrap();
        d.run(&ops, usize::MAX);
        t = next;
    }
    assert_eq!(add(&t, b"d", 9).err(), Some(TableError::Full));
    assert_eq!(add(&t, b"a", 9).err(), Some(TableError::Exists));
    assert_eq!(add(&t, b"a/b", 9).err(), Some(TableError::Invalid));
    assert_eq!(t.remove(b"d", CRC).err(), Some(TableError::NotFound));

    // Volume b is written, removed, and d made in its place.
    let mut m = Machine::new(d, &t.volumes[1]);
    for i in 0..5 {
        let fd = m.open(&format!("/v/{i}"), CREATE).unwrap();
        m.write(fd, 0, &pattern(9, BLOCK)).unwrap();
        m.sync();
    }
    d = m.disk;
    let (next, ops) = t.remove(b"b", CRC).unwrap();
    d.run(&ops, usize::MAX);
    let (last, ops) = add(&next, b"d", 9).unwrap();
    d.run(&ops, usize::MAX);
    assert_eq!(last.volumes[2].start, t.volumes[1].start);
    let (_, dropped) = attach(&d, &last.volumes[2]).unwrap();
    assert_eq!(dropped, None, "b's log is no part of d's");
    let mut m = Machine::new(d, &last.volumes[2]);
    assert!(m.dump().is_empty());
    let fd = m.open("/v/x", CREATE).unwrap();
    m.call(|fs| fs.truncate(fd, 3 * BLOCK as u64)).unwrap();
    assert!(m.read(fd) == [0; 3 * BLOCK], "b's data is not in d");
}

/// A volume with commits 2, 3 and 4, each of a file of one block.
fn three_commits() -> (Disk, Entry) {
    let shape = Shape {
        blocks: 4000,
        ..SMALL
    };
    let (disk, entry) = made(shape);
    let mut m = Machine::new(disk, &entry);
    for i in 0..3 {
        let fd = m.open(&format!("/v/{i}"), CREATE).unwrap();
        m.write(fd, 0, &pattern(i, BLOCK)).unwrap();
        m.sync();
    }
    assert_eq!(m.volume.durable(), Ok(4));
    (m.disk, entry)
}

fn names(disk: &Disk, entry: &Entry) -> Vec<String> {
    Machine::new(disk.clone(), entry)
        .dump()
        .into_keys()
        .collect()
}

#[test]
fn a_damaged_last_commit_is_dropped_and_reported() {
    let (good, entry) = three_commits();
    assert_eq!(attach(&good, &entry).unwrap().1, None);
    let log = entry.start + entry.room.log_at(1);
    let data = entry.start + entry.room.data_at();
    // Its record, then its data.
    for at in [log + 3, data + 2] {
        let mut d = good.clone();
        d.kept.get_mut(&at).unwrap()[99] ^= 1;
        assert_eq!(attach(&d, &entry).unwrap().1, (at != log + 3).then_some(4));
        assert_eq!(names(&d, &entry), ["/v/0", "/v/1"]);
        // It goes on from there; the number is used again.
        let mut m = Machine::new(d, &entry);
        let fd = m.open("/v/new", CREATE).unwrap();
        m.write(fd, 0, &pattern(1, 5000)).unwrap();
        m.sync();
        assert_eq!(attach(&m.disk, &entry).unwrap().1, None);
        assert_eq!(names(&m.disk, &entry), ["/v/0", "/v/1", "/v/new"]);
    }
}

#[test]
fn damage_before_the_last_commit_refuses_the_volume() {
    let (good, entry) = three_commits();
    let log = entry.start + entry.room.log_at(1);
    for at in [entry.start, entry.start + 1, log, log + 1, log + 2] {
        let mut d = good.clone();
        d.kept.get_mut(&at).unwrap()[17] ^= 1;
        assert!(attach(&d, &entry).is_err(), "block {at}");
    }
    // Another volume's header.
    let mut d = good;
    d.kept.insert(entry.start, *header(0, &[2; 16], CRC));
    assert!(attach(&d, &entry).is_err());
}

/// Reads volume `entry` whole: the most that one call went through and all
/// of them together, in blocks, and the calls.
fn work(disk: &Disk, entry: &Entry) -> (u64, u64, usize) {
    let mut a = Attach::new(entry.clone(), None, CRC);
    let (mut most, mut calls) = (0, 0);
    while let Some((at, _)) = a.next() {
        let before = a.touched();
        a.done(|i, b| *b = disk.read(at + i as u64)).unwrap();
        most = most.max(a.touched() - before);
        calls += 1;
    }
    (most, a.touched(), calls)
}

/// An attach goes through a large volume in bounded parts, and all of them
/// together grow with the volume.
#[test]
fn a_volume_attaches_in_bounded_parts() {
    const LARGE: u32 = 1 << 20;
    let shape = Shape {
        blocks: LARGE,
        files: 4,
        ..SMALL
    };
    let mut disk = Disk::default();
    let first = Table::first([7; 16]);
    disk.run(&first.write(CRC), usize::MAX);
    let (table, ops) = first
        .create(b"data", [1; 16], (shape, shape), 1 << 21, CRC)
        .unwrap();
    disk.run(&ops, usize::MAX);
    let entry = &table.volumes[0];

    // A file as large as the volume.
    let mut log = entry.start + entry.room.log_at(1);
    let mut w = Writer::new(Log::new(CRC, &entry.id, 1), 1, 0);
    let mut out = |b: &Block| {
        disk.kept.insert(log, *b);
        log += 1;
    };
    let (dir, ino, first, at) = (0, 1, 0, 0);
    let size = u64::from(LARGE) * BLOCK as u64;
    let made = Change::Make {
        ino,
        dir: false,
        made: 1,
    };
    let count = LARGE;
    let held = Change::Held {
        ino,
        first,
        at,
        count,
    };
    let name = b"f";
    for c in [
        made,
        Change::Name { dir, ino, name },
        Change::Size { ino, size },
        held,
    ] {
        w.push(c, &mut out);
    }
    w.finish(&mut out);
    let (most, all, calls) = work(&disk, entry);
    assert!(most <= TOUCHED_MAX + 4096, "{most} blocks in one call");
    assert!(all <= 3 * u64::from(LARGE), "{all} blocks");
    assert!(calls > 4);
    let volume = attach(&disk, entry).unwrap().0;
    assert_eq!(volume.used(), Some((LARGE, 2)));
}

/// A commit's blocks were all in the cache as it began: a log with a larger
/// one was written by no kernel.
#[test]
fn a_commit_larger_than_the_cache_is_refused() {
    let shape = Shape {
        blocks: 2 * CACHE_MIN,
        ..SMALL
    };
    let (disk, entry) = made(shape);
    let of = |blocks: u32| {
        let mut disk = disk.clone();
        let mut log = entry.start + entry.room.log_at(1);
        let mut out = |b: &Block| {
            disk.kept.insert(log, *b);
            log += 1;
        };
        let (dir, ino, name, made) = (0, 1, b"f", 1);
        let size = u64::from(blocks) * BLOCK as u64;
        let sums = crc(&[0; BLOCK]).to_le_bytes().repeat(blocks as usize);
        let mut w = Writer::new(Log::new(CRC, &entry.id, 1), 1, 0);
        w.push(
            Change::Make {
                ino,
                dir: false,
                made,
            },
            &mut out,
        );
        w.push(Change::Name { dir, ino, name }, &mut out);
        w.push(Change::Size { ino, size }, &mut out);
        let (first, at, sums) = (0, 0, &sums[..]);
        w.push(
            Change::Written {
                ino,
                first,
                at,
                sums,
            },
            &mut out,
        );
        w.finish(&mut out);
        attach(&disk, &entry).map(|(v, _)| v.used())
    };
    assert_eq!(of(CACHE_MIN), Ok(Some((CACHE_MIN, 2))));
    let refused = Refused::Corrupt("a commit larger than the cache");
    assert_eq!(of(CACHE_MIN + 1), Err(refused));
}

#[test]
fn a_full_volume_can_be_overwritten() {
    let shape = Shape {
        blocks: 600,
        ..SMALL
    };
    let (disk, entry) = made(shape);
    let mut m = Machine::new(disk, &entry);
    let fd = m.open("/v/f", CREATE).unwrap();
    m.write(fd, 0, &pattern(1, 599 * BLOCK)).unwrap();
    let other = m.open("/v/g", CREATE).unwrap();
    m.write(other, 0, b"last").unwrap();
    assert_eq!(m.write(other, BLOCK as u64, b"x"), Err(Error::NoSpace));
    assert_eq!(m.write(fd, 599 * BLOCK as u64, b"x"), Err(Error::NoSpace));
    assert_eq!(m.write(fd, 600 * BLOCK as u64, b"x"), Err(Error::NoSpace));
    for seed in 2..5 {
        let data = pattern(seed, 599 * BLOCK);
        m.write(fd, 0, &data).unwrap();
        assert!(m.read(fd) == data);
    }
    // Its length may be the volume's size, and no more.
    let long = |blocks: u64| move |fs: &mut Fs| fs.truncate(fd, blocks * BLOCK as u64);
    assert_eq!(m.call(long(601)), Err(Error::TooBig));
    assert_eq!(m.call(long(600)), Ok(()));
    assert_eq!(m.call(long(599)), Ok(()));
    // Removed but open, a file keeps its blocks; closed, it gives them back.
    m.call(|fs| fs.unlink(None, b"/v/f", false)).unwrap();
    m.sync();
    assert!(m.read(fd) == pattern(4, 599 * BLOCK));
    assert_eq!(m.write(other, BLOCK as u64, b"x"), Err(Error::NoSpace));
    m.fs.close(fd).unwrap();
    m.write(other, 0, &pattern(6, 600 * BLOCK)).unwrap();
    m.sync();
    let mut m = Machine::new(m.disk, &entry);
    let dump = m.dump();
    assert!(dump["/v/g"] == Some(pattern(6, 600 * BLOCK)) && dump.len() == 1);
}

#[test]
fn a_file_cut_and_grown_again_reads_zeros_between() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::new(disk, &entry);
    let fd = m.open("/v/f", CREATE).unwrap();
    m.write(fd, 0, &pattern(1, 5 * BLOCK)).unwrap();
    m.sync();
    m.call(|fs| fs.truncate(fd, 100)).unwrap();
    m.write(fd, 4 * BLOCK as u64, b"end").unwrap();
    m.sync();
    let mut want = pattern(1, 5 * BLOCK)[..100].to_vec();
    want.resize(4 * BLOCK, 0);
    want.extend(b"end");
    let dump = Machine::new(m.disk, &entry).dump();
    assert!(dump["/v/f"].as_ref() == Some(&want));
}

#[test]
fn numbers_used_again_are_told_apart() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::new(disk, &entry);
    m.fs.mkdir(None, b"/v/d").unwrap();
    m.fs.mkdir(None, b"/v/d/x").unwrap();
    m.sync();
    // Another directory with the number of the first, holding what it held.
    m.fs.rename(None, b"/v/d/x", None, b"/v/x").unwrap();
    m.fs.unlink(None, b"/v/d", true).unwrap();
    m.fs.mkdir(None, b"/v/e").unwrap();
    m.fs.rename(None, b"/v/x", None, b"/v/e/x").unwrap();
    m.sync();
    assert_eq!(names(&m.disk, &entry), ["/v/e", "/v/e/x"]);
}

#[test]
fn a_file_removed_around_a_commit() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::new(disk, &entry);
    // Removed while open: it works on, and no commit has it.
    let fd = m.open("/v/open", CREATE).unwrap();
    m.fs.unlink(None, b"/v/open", false).unwrap();
    m.write(fd, 0, &pattern(1, 3 * BLOCK)).unwrap();
    m.sync();
    assert!(m.read(fd) == pattern(1, 3 * BLOCK));
    assert!(names(&m.disk, &entry).is_empty());
    m.fs.close(fd).unwrap();
    // Removed once its commit began: that commit has it whole.
    let fd = m.open("/v/f", CREATE).unwrap();
    m.write(fd, 0, &pattern(2, 3 * BLOCK)).unwrap();
    m.fs.close(fd).unwrap();
    let commit = m.volume.sync().unwrap();
    let first = m.volume.next(0).unwrap();
    m.disk.arrive(first.tag, &first.op);
    m.flying.push(first);
    m.fs.unlink(None, b"/v/f", false).unwrap();
    while m.volume.durable().unwrap() < commit {
        m.answer(0);
    }
    m.disk.cut(|| false);
    let dump = Machine::new(m.disk, &entry).dump();
    assert!(dump["/v/f"] == Some(pattern(2, 3 * BLOCK)) && dump.len() == 1);
}

#[test]
fn names_that_come_and_go_cost_nothing() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::started(disk, &entry);
    for i in 0..5000 {
        let name = format!("/v/{i}");
        m.fs.mkdir(None, name.as_bytes()).unwrap();
        m.fs.unlink(None, name.as_bytes(), true).unwrap();
    }
    m.now += COMMIT_MS;
    m.volume.sync().unwrap();
    assert!(m.volume.next(m.now).is_none(), "nothing to commit");
}

#[test]
fn a_large_tree_changes_logs_as_it_was() {
    let shape = Shape {
        blocks: 1,
        files: 6000,
        cache: CACHE_MIN,
    };
    let (disk, entry) = made(shape);
    let mut m = Machine::new(disk, &entry);
    let name = |i: usize, round: usize| format!("/v/{i:0200}-{round}").into_bytes();
    for i in 0..5000 {
        m.call(|fs| fs.mkdir(None, &name(i, 0))).unwrap();
    }
    m.sync();
    let generation = |m: &Machine| {
        let slots = [0, 1].map(|i| m.disk.read(entry.start + i));
        format::generation([&slots[0], &slots[1]], &entry.id, CRC).unwrap()
    };
    let (first, mut waited) = (generation(&m), false);
    for round in 1.. {
        assert!(round < 200, "the log never fills");
        for i in 0..80 {
            let i = (round * 80 + i) % 5000;
            let was = (0..round).rev().map(|r| name(i, r));
            let old = was.into_iter().find(|n| m.fs.stat(None, n).is_ok());
            let old = old.unwrap();
            m.call(|fs| fs.rename(None, &old, None, &name(i, round)))
                .unwrap();
        }
        while m.answer(0) {} // no commit is under way
        let before = list(&mut m.fs, "/v");
        let commit = m.volume.sync().unwrap();
        // What changes while the commit is written is not in it.
        let mut n = 0;
        m.send();
        while m.volume.durable().unwrap() < commit {
            let new = format!("/v/new-{round}-{n}");
            match m.fs.mkdir(None, new.as_bytes()) {
                Ok(()) => m.fs.unlink(None, new.as_bytes(), true).unwrap(),
                Err(Error::Wait) => waited = true,
                Err(e) => panic!("{e:?}"),
            }
            let old = format!("/v/last-{round}-{n}");
            if m.fs.mkdir(None, old.as_bytes()).is_ok() {
                n += 1;
            }
            m.answer(5);
        }
        if generation(&m) >= first + 2 {
            let mut d = m.disk.clone();
            d.cut(|| false);
            let mut after = Machine::new(d, &entry);
            assert!(list(&mut after.fs, "/v") == before);
            break;
        }
        for i in 0..n {
            let old = format!("/v/last-{round}-{i}");
            m.call(|fs| fs.unlink(None, old.as_bytes(), true)).unwrap();
        }
    }
    assert!(waited, "calls wait while the tree is read");
}

#[test]
fn a_volume_holds_as_many_files_as_it_was_made_for() {
    let shape = Shape {
        blocks: 1,
        files: 6000,
        cache: CACHE_MIN,
    };
    let (disk, entry) = made(shape);
    let mut m = Machine::new(disk, &entry);
    let name = |i: u32| format!("/v/{i:0200}");
    for i in 1..shape.files {
        m.call(|fs| fs.mkdir(None, name(i).as_bytes())).unwrap();
    }
    let more = |m: &mut Machine| m.call(|fs| fs.mkdir(None, b"/v/more"));
    assert_eq!(more(&mut m), Err(Error::NoSpace));
    m.call(|fs| fs.unlink(None, name(77).as_bytes(), true))
        .unwrap();
    assert_eq!(more(&mut m), Ok(()));
    m.sync();
    let mut m = Machine::new(m.disk, &entry);
    let dump = m.dump();
    assert_eq!(dump.len(), shape.files as usize - 1);
    assert!(dump.contains_key("/v/more") && !dump.contains_key(&name(77)));
}

#[test]
fn changes_commit_after_a_while() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::new(disk, &entry);
    assert!(m.volume.next(0).is_none(), "nothing to do");
    assert_eq!(m.volume.due(0), None);
    m.call(|fs| fs.mkdir(None, b"/v/d")).unwrap();
    m.now = 1000;
    let wants = |m: &Machine| m.volume.with(|t| t.wants_disk());
    assert!(wants(&m), "a change to count from");
    assert!(!m.answer(0));
    assert!(!wants(&m), "nothing until it is due");
    assert_eq!(m.volume.due(m.now), Some(COMMIT_MS));
    m.now += COMMIT_MS - 1;
    assert!(!m.answer(0));
    assert_eq!(m.volume.due(m.now), Some(1));
    m.now += 1;
    assert_eq!(m.volume.due(m.now), Some(0));
    while m.answer(0) {}
    assert_eq!(m.volume.due(m.now), None);
    assert_eq!(m.volume.durable(), Ok(2));
    m.now += 10 * COMMIT_MS;
    assert!(!m.answer(0), "one commit was enough");
    m.disk.cut(|| false);
    assert_eq!(names(&m.disk, &entry), ["/v/d"]);
}

#[test]
fn a_volume_finishes_with_a_commit_only_if_it_changed() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::new(disk, &entry);
    let durable = m.volume.durable().unwrap();
    assert_eq!(m.volume.finish(), Ok(durable));
    assert!(m.volume.next(m.now).is_none(), "nothing to write");
    m.call(|fs| fs.mkdir(None, b"/v/d")).unwrap();
    let last = m.volume.finish().unwrap();
    assert!(last > durable);
    while m.answer(0) {}
    assert_eq!(m.volume.durable(), Ok(last));
    m.disk.cut(|| false);
    assert_eq!(names(&m.disk, &entry), ["/v/d"]);
}

/// What the kernel does with a cell's files besides calls: the copy a child
/// starts with, and views of them for other cells.
#[test]
fn a_volume_stays_out_of_copies_of_a_cells_files() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::new(disk, &entry);
    let fd = m.open("/v/f", CREATE).unwrap();
    m.write(fd, 0, b"data").unwrap();
    m.fs.put_file(b"/own", b"x").unwrap();
    let mut bytes = Vec::new();
    m.fs.encode(&mut bytes);
    let mut copy = Fs::decode(&bytes).unwrap();
    copy.forget_detached(|_| unreachable!("no link"));
    assert!(!copy.on_disk());
    assert!(copy.read(fd, &mut [0; 4], None).is_err());
    assert_eq!(copy.stat(None, b"/v/f").err(), Some(Error::NotFound));
    assert!(copy.stat(None, b"/own").is_ok());

    let invalid = Some(Error::Invalid);
    assert_eq!(m.fs.snapshot(b"/v").err(), invalid);
    let lock = |t| -> Box<dyn Lock> { Box::new(Alone(Mutex::new(t))) };
    assert!(m.fs.share(b"/v", lock).is_err());
    assert_eq!(m.dump()["/v/f"].as_deref(), Some(&b"data"[..]));
}

#[test]
fn calls_that_wait_together_share_a_commit() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::started(disk, &entry);
    assert_eq!(m.volume.sync(), Ok(2), "nothing to wait for");
    m.call(|fs| fs.mkdir(None, b"/v/a")).unwrap();
    assert_eq!(m.volume.sync(), Ok(3));
    assert_eq!(m.volume.sync(), Ok(3));
    m.send(); // commit 3 is under way
    assert_eq!(m.volume.sync(), Ok(3));
    m.call(|fs| fs.mkdir(None, b"/v/b")).unwrap();
    assert_eq!(m.volume.sync(), Ok(4));
    while m.answer(0) {}
    assert_eq!(m.volume.durable(), Ok(4));
}

#[test]
fn readers_do_not_hold_up_a_commit() {
    const BLOCKS: u64 = 4000;
    let shape = Shape {
        blocks: BLOCKS as u32,
        ..SMALL
    };
    let (disk, entry) = made(shape);
    let mut m = Machine::new(disk, &entry);
    let fd = m.open("/v/f", CREATE).unwrap();
    m.write(fd, 0, &pattern(1, BLOCKS as usize * BLOCK))
        .unwrap();
    m.sync();
    m.fs.mkdir(None, b"/v/d").unwrap();
    let commit = m.volume.sync().unwrap();
    // More readers than requests in flight, never done.
    let (mut next, mut reads) = (0, [0; 12]);
    for _ in 0..200 {
        for at in &mut reads {
            let read = |at| m.fs.read_with(fd, at, 1, |_| true);
            while read(*at) != Err(Error::Wait) {
                next = (next + 97) % BLOCKS;
                *at = next * BLOCK as u64;
            }
        }
        m.answer(0);
        if m.volume.durable() == Ok(commit) {
            return;
        }
    }
    panic!("the commit never ends");
}

#[test]
fn a_failed_request_fails_the_volume_for_good() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::new(disk, &entry);
    let fd = m.open("/v/f", CREATE).unwrap();
    m.write(fd, 0, b"kept").unwrap();
    m.sync();
    m.write(fd, 0, b"lost").unwrap();
    m.volume.sync().unwrap();
    m.send();
    let r = m.flying.pop().unwrap();
    m.volume.done(r.tag, false, |_, _| unreachable!()).unwrap();
    let io = Error::Io;
    assert_eq!(m.volume.sync(), Err(io));
    assert_eq!(m.volume.durable(), Err(io));
    assert_eq!(m.fs.read(fd, &mut [0; 4], Some(0)), Err(io));
    assert_eq!(m.fs.write(fd, b"x", Some(0)), Err(io));
    assert_eq!(m.fs.truncate(fd, 0), Err(io));
    assert_eq!(m.fs.stat(None, b"/v/f"), Err(io));
    assert_eq!(m.fs.mkdir(None, b"/v/d"), Err(io));
    assert_eq!(m.fs.open(None, b"/v/f", READ, 0), Err(io));
    m.now += COMMIT_MS;
    assert!(m.volume.next(m.now).is_none(), "the disk is left alone");
    m.fs.close(fd).unwrap();
    // The cell's own files go on, and the next attach finds the volume.
    m.fs.put_file(b"/own", b"x").unwrap();
    // Attached again, with the power on or after it went, it works.
    for cut in [false, true] {
        let mut disk = m.disk.clone();
        if cut {
            disk.cut(|| false);
        }
        let mut m = Machine::new(disk, &entry);
        // The commit under way may count, if all of it is there.
        let found = m.dump()["/v/f"].clone().unwrap();
        assert!(found == b"kept" || !cut && found == b"lost");
        let fd = m.open("/v/f", CREATE).unwrap();
        m.write(fd, 0, b"more").unwrap();
        m.sync();
        assert_eq!(names(&m.disk, &entry), ["/v/f"]);
    }
}

#[test]
fn a_commit_without_a_place_for_its_data_fails_the_volume() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::started(disk, &entry);
    let fd = m.open("/v/f", CREATE).unwrap();
    m.write(fd, 0, b"data").unwrap();
    m.volume.with(|t| t.take_all_places());
    m.volume.sync().unwrap();
    m.send();
    assert!(m.flying.is_empty());
    let io = Error::Io;
    assert_eq!(m.volume.durable(), Err(io));
    assert_eq!(m.volume.sync(), Err(io));
    assert_eq!(m.fs.fstat(fd).err(), Some(io));
    assert_eq!(m.fs.seek(fd, 0, crate::Whence::End), Err(io));
    assert_eq!(m.fs.read_position(fd, None), Err(io));
}

#[test]
fn a_commit_whose_flush_failed_is_dropped() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::new(disk, &entry);
    let fd = m.open("/v/f", CREATE).unwrap();
    m.write(fd, 0, b"kept").unwrap();
    m.sync();
    assert_eq!(m.volume.last(), None, "it works");
    m.write(fd, 0, b"lost").unwrap();
    m.volume.sync().unwrap();
    while !matches!(m.flying[..], [Request { op: Op::Flush, .. }]) {
        m.answer(0);
    }
    let last = m.fail(0, || false);
    // Every block of it can be read, yet the disk has none.
    let (_, dropped) = attach_again(&m.disk, &entry, last).unwrap();
    assert_eq!(dropped, Some(3));
    let mut m = Machine::again(m.disk, &entry, last);
    assert_eq!(m.dump()["/v/f"].as_deref(), Some(&b"kept"[..]));
    // Only read, so never written.
    m.now += 2 * COMMIT_MS;
    m.send();
    assert!(m.flying.is_empty() && !m.volume.is_committing());
    assert_eq!(m.volume.last(), last, "still needed to attach it again");
    m.fs.mkdir(None, b"/v/d").unwrap();
    m.sync();
    assert_eq!(m.volume.last(), None, "a later commit is durable");
    m.disk.cut(|| false);
    let mut m = Machine::new(m.disk, &entry);
    let dump = m.dump();
    assert_eq!(dump["/v/f"].as_deref(), Some(&b"kept"[..]));
    assert!(dump.contains_key("/v/d"));
}

/// The host tells one flush only that blocks were lost: here one that
/// another volume, or whoever writes the table, sent at any point of a
/// commit, the first after an attach or a later one. The volume's own flush
/// then succeeds, and the power goes, or the volume is attached again and
/// goes on. What it acknowledged is there.
#[test]
fn a_flush_that_fails_for_another_loses_nothing_acknowledged() {
    let data = pattern(3, 9000);
    let mut failed = [0, 0];
    for (first, seed) in (0..32).map(|i| (i % 2 == 0, i / 2)) {
        for point in 0.. {
            let (disk, entry) = made(SMALL);
            let mut m = Machine::started(disk, &entry);
            let fd = m.open("/v/f", CREATE).unwrap();
            m.write(fd, 0, b"kept").unwrap();
            m.sync();
            if first {
                m = Machine::new(m.disk, &entry);
            }
            let fd = m.open("/v/f", CREATE).unwrap();
            m.write(fd, 0, &data).unwrap();
            let commit = m.volume.sync().unwrap();
            for i in 0..point {
                m.answer(i);
            }
            let over = m.volume.durable() == Ok(commit);
            m.disk.fail(coin(seed));
            let fails = m.volume.flush_failed();
            assert!(!over || !fails, "nothing of it was in doubt");
            while m.volume.durable().is_ok_and(|d| d < commit) {
                assert!(m.answer(1), "a commit that never ends");
            }
            assert_eq!(m.volume.durable().is_err(), fails);
            for r in std::mem::take(&mut m.flying) {
                m.volume.done(r.tag, true, |_, _| ()).unwrap();
            }
            failed[usize::from(fails)] += 1;

            let mut cut = m.disk.clone();
            cut.cut(coin(seed));
            let found = Machine::new(cut, &entry).dump()["/v/f"].clone().unwrap();
            let there = found == data;
            assert!(there || fails && found == b"kept", "point {point}");
            if fails {
                m = Machine::again(m.disk, &entry, m.volume.last());
                let fd = m.open("/v/f", CREATE).unwrap();
                m.write(fd, 0, &data).unwrap();
                m.sync();
                m.disk.cut(|| false);
                let found = Machine::new(m.disk, &entry).dump();
                assert_eq!(found["/v/f"].as_ref(), Some(&data));
            }
            if over {
                break;
            }
        }
    }
    assert!(failed[0] >= 32 && failed[1] > 32, "{failed:?}");
}

/// What a cell wrote that no request carries yet is not in doubt.
#[test]
fn a_volume_that_sent_nothing_goes_on_after_a_failed_flush() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::started(disk, &entry);
    let fd = m.open("/v/f", CREATE).unwrap();
    m.write(fd, 0, b"kept").unwrap();
    m.disk.fail(|| false);
    assert!(!m.volume.flush_failed());
    m.sync();
    m.disk.cut(|| false);
    let dump = Machine::new(m.disk, &entry).dump();
    assert_eq!(dump["/v/f"].as_deref(), Some(&b"kept"[..]));
}

/// The same for the table: a volume's flush takes its error at any point.
#[test]
fn a_table_is_not_durable_after_a_flush_that_failed_for_a_volume() {
    let (disk, _) = made(SMALL);
    let one = disk.table().unwrap().unwrap();
    let (two, ops) = one
        .create(b"new", [2; 16], (SMALL, SMALL), BLOCKS, CRC)
        .unwrap();
    for (point, seed) in (0..=ops.len()).flat_map(|p| (0..64).map(move |s| (p, s))) {
        let mut d = disk.clone();
        let mut steps = Steps::new(ops.clone());
        let mut sent = 0;
        let end = loop {
            if sent == point {
                d.fail(coin(seed));
                steps.flush_failed();
            }
            match steps.next() {
                Ok(Some(op)) => d.run(&[op], usize::MAX),
                end => break end.map(|_| ()),
            }
            sent += 1;
        };
        d.cut(coin(seed));
        let table = d.table().unwrap().unwrap();
        assert!(
            table == two || end.is_err() && table == one,
            "point {point}"
        );
        for v in &table.volumes {
            assert!(Machine::new(d.clone(), v).dump().is_empty());
        }
        // Before the first request, nothing of it was in doubt.
        assert_eq!(end.is_ok(), point == 0, "point {point}");
    }
}

#[test]
fn a_new_kernel_makes_the_last_commit_durable_before_the_next() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::new(disk, &entry);
    let fd = m.open("/v/f", CREATE).unwrap();
    m.write(fd, 0, b"kept").unwrap();
    m.sync();
    m.write(fd, 0, &pattern(3, 9000)).unwrap();
    m.volume.sync().unwrap();
    while !matches!(m.flying[..], [Request { op: Op::Flush, .. }]) {
        m.answer(0);
    }
    m.fail(0, || false).unwrap();
    // The host shows the commit it has not on disk, and nothing tells.
    for change in [false, true] {
        let mut m = Machine::new(m.disk.clone(), &entry);
        assert_eq!(m.dump()["/v/f"], Some(pattern(3, 9000)));
        m.now += 2 * COMMIT_MS;
        m.send();
        assert!(m.flying.is_empty(), "only read, so never written");
        // An `fsync` that finds nothing to write must not trust it either.
        if change {
            m.fs.mkdir(None, b"/v/d").unwrap();
        }
        m.sync();
        m.disk.cut(|| false);
        let dump = Machine::new(m.disk, &entry).dump();
        assert_eq!(dump["/v/f"], Some(pattern(3, 9000)));
        assert_eq!(dump.contains_key("/v/d"), change);
    }
}

#[test]
fn a_commit_never_acknowledged_may_go_when_writing_it_again_fails() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::new(disk, &entry);
    m.fs.mkdir(None, b"/v/a").unwrap();
    m.sync();
    m.fs.mkdir(None, b"/v/b").unwrap();
    m.volume.sync().unwrap();
    while !matches!(m.flying[..], [Request { op: Op::Flush, .. }]) {
        m.answer(0);
    }
    m.fail(0, || false).unwrap();
    let mut m = Machine::new(m.disk, &entry);
    assert_eq!(names(&m.disk, &entry), ["/v/a", "/v/b"]);
    m.volume.sync().unwrap();
    let last = m.fail(0, || false);
    // Now the host shows what the disk has.
    m.disk.shown.clear();
    let mut m = Machine::again(m.disk, &entry, last);
    assert_eq!(m.dump().keys().collect::<Vec<_>>(), ["/v/a"]);
    m.sync();
}

#[test]
fn a_last_commit_that_changes_fails_the_volume_unwritten() {
    let (good, entry) = three_commits();
    let log = entry.start + entry.room.log_at(1);
    let data = entry.start + entry.room.data_at();
    // Its record, then its data.
    for at in [log + 3, data + 2] {
        let mut m = Machine::new(good.clone(), &entry);
        m.disk.kept.get_mut(&at).unwrap()[99] ^= 1;
        m.fs.mkdir(None, b"/v/d").unwrap();
        m.volume.sync().unwrap();
        let why = loop {
            let r = m.volume.next(m.now).expect("it goes on");
            let Op::Read { at, .. } = r.op else {
                panic!("{:?}", r.op);
            };
            let disk = &m.disk;
            let out = m
                .volume
                .done(r.tag, true, |i, b| *b = disk.read(at + i as u64));
            if let Err(why) = out {
                break why;
            }
        };
        assert_eq!(why, "its last commit does not read back as it was");
        assert_eq!(m.volume.durable(), Err(Error::Io));
        assert!(m.volume.next(m.now).is_none());
    }
}

#[test]
fn a_failed_copy_leaves_the_file_as_it_was() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::started(disk, &entry);
    let fd = m.open("/v/f", CREATE).unwrap();
    let data = pattern(1, BLOCK);
    m.write(fd, 0, &data).unwrap();
    let half = |b: &mut [u8]| {
        b[0] = !b[0];
        false
    };
    m.volume.sync().unwrap();
    m.send(); // the block is being written
    assert_eq!(m.fs.write_with(fd, 0, 10, half), Ok(None));
    assert!(m.read(fd) == data);
    m.sync(); // it is as on disk
    assert_eq!(m.fs.write_with(fd, 0, 10, half), Ok(None));
    assert_eq!(m.fs.write_with(fd, 2 * BLOCK as u64, 10, half), Ok(None));
    assert!(m.read(fd) == data);
    assert_eq!(m.volume.sync(), m.volume.durable(), "nothing changed");
}

#[test]
fn a_file_read_in_order_is_read_ahead() {
    let shape = Shape {
        blocks: 200,
        ..SMALL
    };
    let (disk, entry) = made(shape);
    let mut m = Machine::new(disk, &entry);
    let fd = m.open("/v/f", CREATE).unwrap();
    m.write(fd, 0, &pattern(1, 200 * BLOCK)).unwrap();
    m.sync();
    let mut m = Machine::new(m.disk, &entry);
    let fd = m.open("/v/f", READ).unwrap();
    let mut read = |block: u64, len: usize| {
        let mut asked = Vec::new();
        while m.fs.read_with(fd, block * BLOCK as u64, len, |_| true) == Err(Error::Wait) {
            m.send();
            asked.extend(m.flying.iter().map(|r| match r.op {
                Op::Read { blocks, .. } => blocks,
                _ => panic!("{r:?}"),
            }));
            while m.answer(0) {}
        }
        asked
    };
    assert_eq!(read(100, 1), [1], "one block, out of order");
    assert_eq!(read(150, 4 * BLOCK), [4], "what was asked");
    assert_eq!(read(0, 1), [16]);
    assert_eq!(read(15, 1), []);
    assert_eq!(read(16, 1), [16], "in order");
}

fn encoded(fs: &Fs) -> Vec<u8> {
    let mut bytes = Vec::new();
    fs.encode(&mut bytes);
    assert_eq!(bytes.len(), fs.encoded_len());
    bytes
}

/// A machine whose cell has `/v/d/f` open past its first half, `/v/gone`
/// open and removed, and works in `/v/d`.
fn with_open_files() -> (Machine, Entry, [u32; 2]) {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::new(disk, &entry);
    m.call(|fs| fs.mkdir(None, b"/v/d")).unwrap();
    let f = m.open("/v/d/f", CREATE).unwrap();
    m.write(f, 0, b"halfrest").unwrap();
    m.fs.set_offset(f, 4).unwrap();
    let gone = m.open("/v/gone", CREATE).unwrap();
    m.write(gone, 0, b"still").unwrap();
    m.call(|fs| fs.unlink(None, b"/v/gone", false)).unwrap();
    m.fs.chdir(b"/v/d").unwrap();
    (m, entry, [f, gone])
}

fn rest(m: &mut Machine, fd: u32) -> crate::Result<Vec<u8>> {
    let mut data = vec![0; 16];
    let n = m.call(|fs| fs.read(fd, &mut data, None))?;
    data.truncate(n);
    Ok(data)
}

/// Spec `snapshots`, "Volumes in snapshots" (format version 20): what a
/// suspended cell had open on its volume comes back as it was, a removed
/// file included, and goes for good when the cell closes it.
#[test]
fn files_open_on_a_volume_come_back_with_it() {
    let (mut m, _, [f, gone]) = with_open_files();
    let bytes = encoded(&m.fs);
    let parked = m.fs.park();
    m.fs = Fs::decode(&bytes).unwrap();
    assert_eq!(encoded(&m.fs), bytes, "one encoding");
    // Another cell takes every number the volume has free.
    let mut other = Fs::new();
    other.mount_live(b"/w", &m.volume, true).unwrap();
    std::mem::swap(&mut m.fs, &mut other);
    for i in 0..4 {
        let fd = m.open(&format!("/w/{i}"), CREATE).unwrap();
        m.write(fd, 0, b"other").unwrap();
    }
    std::mem::swap(&mut m.fs, &mut other);

    assert_eq!(m.fs.kind(f), Err(Error::Io), "no volume yet");
    m.fs.attach(0, &m.volume, true).unwrap();
    m.fs.forget_detached(|_| unreachable!("no link"));
    drop(parked);
    assert_eq!(rest(&mut m, f).unwrap(), b"rest");
    assert_eq!(m.read(gone), b"still");
    m.write(gone, 5, b" here").unwrap();
    assert_eq!(m.read(gone), b"still here");
    assert_eq!(m.fs.getcwd().unwrap(), b"/v/d");
    let by_name = m.call(|fs| fs.open(None, b"f", READ, 0)).unwrap();
    assert_eq!(m.read(by_name), b"halfrest");
    // Nothing else holds the removed file now.
    let (ino, _) = m.fs.fstat(gone).unwrap().map(|s| (s.ino, s.size)).unwrap();
    m.fs.close(gone).unwrap();
    let fd = m.open("/v/new", CREATE).unwrap();
    assert_eq!(m.fs.fstat(fd).unwrap().unwrap().ino, ino, "its number");
}

/// Spec `snapshots`, "Locks across suspend and copies": of what a suspended
/// cell had open on its volume, only what held a lock fails once it is back.
#[test]
fn a_file_locked_on_a_volume_does_not_come_back() {
    let (mut m, _, [f, gone]) = with_open_files();
    m.fs.flock(f, Some(true), (1, false)).unwrap();
    let bytes = encoded(&m.fs.clone()); // as the kernel saves a cell's files
    m.fs.lose_locks(None);
    let parked = m.fs.park();
    let mut other = Fs::new();
    other.mount_live(b"/w", &m.volume, true).unwrap();
    let theirs = other.open(None, b"/w/d/f", CREATE, 2).unwrap();
    other.flock(theirs, Some(true), (2, false)).unwrap();

    m.fs = Fs::decode(&bytes).unwrap();
    m.fs.attach(0, &m.volume, true).unwrap();
    m.fs.forget_detached(|_| unreachable!("no link"));
    drop(parked);
    assert_eq!(rest(&mut m, f), Err(Error::Io));
    assert_eq!(m.read(gone), b"still");
    let again = m.open("/v/d/f", CREATE).unwrap();
    assert_eq!(m.read(again), b"halfrest");
    let taken = m.fs.flock(again, Some(true), (3, false));
    assert_eq!(taken, Err(Error::Again));
}

/// A node is known by the commit that made it too: a number used again is
/// another file, and the descriptor on the one that went fails.
#[test]
fn a_number_used_again_is_not_the_file_that_was_open() {
    let (mut m, _, [f, gone]) = with_open_files();
    m.sync();
    let bytes = encoded(&m.fs);
    m.fs = Fs::new();
    m.fs.mount_live(b"/v", &m.volume, true).unwrap();
    for i in 0..4 {
        m.open(&format!("/v/{i}"), CREATE).unwrap();
    }
    m.fs = Fs::decode(&bytes).unwrap();
    m.fs.attach(0, &m.volume, true).unwrap();
    assert_eq!(rest(&mut m, f).unwrap(), b"rest");
    assert_eq!(rest(&mut m, gone), Err(Error::Io));
}

/// Spec `snapshots`, "Loaded in another VM" and "Loaded without its
/// volume": the volume read again from the disk gives the same files; what
/// was removed is no longer there, and with no volume nothing is.
#[test]
fn files_open_on_a_volume_come_back_from_the_disk() {
    let (mut m, entry, [f, gone]) = with_open_files();
    m.sync();
    let (id, commit) = m.volume.stored().unwrap();
    assert_eq!((id, Ok(commit)), (entry.id, m.volume.durable()));
    let bytes = encoded(&m.fs);
    m.disk.cut(|| false);
    let mut m = Machine::new(m.disk, &entry);
    m.fs = Fs::decode(&bytes).unwrap();
    let mut without = m.fs.clone();
    m.fs.attach(0, &m.volume, true).unwrap();
    assert_eq!(rest(&mut m, f).unwrap(), b"rest");
    assert_eq!(rest(&mut m, gone), Err(Error::Io));
    assert_eq!(m.fs.getcwd().unwrap(), b"/v/d");

    without.forget_detached(|_| unreachable!("no link"));
    assert_eq!(without.kind(f), Err(Error::Io));
    assert!(list(&mut without, "/v").is_empty());
}

/// The commit a snapshot names holds every change its cell made, asked for
/// or not.
#[test]
fn the_commit_recorded_holds_every_change() {
    let (mut m, entry, _) = with_open_files();
    let (_, commit) = m.volume.stored().unwrap();
    assert!(m.volume.durable().unwrap() < commit);
    m.sync();
    assert_eq!(m.volume.durable(), Ok(commit));
    m.disk.cut(|| false);
    assert_eq!(names(&m.disk, &entry), ["/v/d", "/v/d/f"]);
}

/// A call that waited for a commit waits for the next one, through the
/// mount point its snapshot named.
#[test]
fn a_wait_for_a_commit_goes_on_after_a_snapshot() {
    let (mut m, _, [f, _]) = with_open_files();
    let (mount, number) = m.fs.sync(f).unwrap().expect("changes");
    let at = m.fs.mount_point_of(mount).unwrap();
    let bytes = encoded(&m.fs);
    m.fs = Fs::decode(&bytes).unwrap();
    assert_eq!(m.fs.sync_again(at), Err(Error::Io), "no volume yet");
    m.fs.attach(0, &m.volume, true).unwrap();
    let (mount, again) = m.fs.sync_again(at).unwrap();
    assert!(again >= number);
    assert_eq!(m.fs.is_durable(mount, again), Ok(false));
    while m.answer(0) {}
    assert_eq!(m.fs.is_durable(mount, again), Ok(true));
}

/// Files with a volume decoded, their other live views forgotten, encode
/// it as it was.
#[test]
fn a_volume_no_one_attached_stays_recorded() {
    let (mut m, _, [f, _]) = with_open_files();
    let mut owner = Fs::new();
    owner.put_file(b"/s/x", b"x").unwrap();
    let lock = |t| -> Box<dyn Lock> { Box::new(Alone(Mutex::new(t))) };
    let shared = owner.share(b"/s", lock).unwrap();
    m.fs.mount_live(b"/first", &shared, false).unwrap();
    let mut back = Fs::decode(&encoded(&m.fs)).unwrap();
    assert_eq!(back.detached().len(), 2);
    back.keep_detached(&[m.fs.live_mount(&m.volume).unwrap()]);
    m.fs = Fs::decode(&encoded(&back)).unwrap();
    assert_eq!(m.fs.detached(), [(b"/v".to_vec(), true, false)]);
    m.fs.attach(0, &m.volume, true).unwrap();
    assert_eq!(rest(&mut m, f).unwrap(), b"rest");
}

/// Bytes that name an open file at no volume's mount point are refused, and
/// ones that name any node or commit read that node or nothing.
#[test]
fn forged_open_files_are_refused_or_closed() {
    let (m, _, [f, _]) = with_open_files();
    let good = encoded(&m.fs);
    let point = m.fs.mount_point_of(0).unwrap();
    // The working directory's record ends the encoding.
    let cwd = good.len() - 16;
    assert_eq!(good[cwd..cwd + 4], point.to_le_bytes());
    for at in [0, point + 1, u32::MAX] {
        let mut b = good.clone();
        b[cwd..cwd + 4].copy_from_slice(&at.to_le_bytes());
        assert!(Fs::decode(&b).is_err(), "at {at}");
    }
    // A working directory elsewhere than its record says.
    let elsewhere = [&0u32.to_le_bytes(), &good[4..]].concat();
    assert_eq!(good[..4], point.to_le_bytes());
    assert!(Fs::decode(&elsewhere).is_err());
    assert!(Fs::decode(&good[..good.len() - 1]).is_err());
    assert!(Fs::decode(&[&good[..], &[0]].concat()).is_err());
    let file = m.fs.fstat(f).unwrap().unwrap().ino as u32;
    for ino in [file, 1000, u32::MAX] {
        let mut b = good.clone();
        b[cwd + 4..cwd + 8].copy_from_slice(&ino.to_le_bytes());
        let mut fs = Fs::decode(&b).unwrap();
        fs.attach(0, &m.volume, true).unwrap();
        assert_eq!(fs.getcwd().unwrap(), b"/v", "no directory there");
    }
}

/// Design D8: a descriptor open for writing, as bytes from anyone may say it
/// was, writes nothing through a view that may only read.
#[test]
fn a_read_only_view_is_not_written_through_a_forged_descriptor() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::new(disk, &entry);
    let f = m.open("/v/f", CREATE).unwrap();
    m.write(f, 0, b"as it was").unwrap();
    let mut reader = Fs::new();
    reader.mount_live(b"/v", &m.volume, false).unwrap();
    let read = OpenFlags {
        read: true,
        ..OpenFlags::default()
    };
    let r = reader.open(None, b"/v/f", read, 0).unwrap();
    let (honest, mut forged) = (encoded(&reader), encoded(&reader));
    // The one description's flags, before its volume's record: found as the
    // only byte that makes them `O_RDWR` when set.
    let at = (0..honest.len()).find(|&i| {
        forged[i] ^= 2;
        let there = Fs::decode(&forged).is_ok_and(|fs| fs.status_flags(r) == Ok(2));
        if !there {
            forged[i] ^= 2;
        }
        there
    });
    assert!(at.is_some(), "no flags in the encoding");
    let mut fs = Fs::decode(&forged).unwrap();
    fs.attach(0, &m.volume, true).unwrap();
    std::mem::swap(&mut m.fs, &mut fs);
    assert_eq!(m.write(r, 0, b"forged"), Err(Error::ReadOnly));
    assert_eq!(m.call(|fs| fs.truncate(r, 0)), Err(Error::ReadOnly));
    assert_eq!(rest(&mut m, r).unwrap(), b"as it was");
}

/// Spec `fork`, "Copies read their source's volumes": a copy changes
/// nothing on the volume, through a descriptor open for writing too; one
/// with no volume to write goes on sharing its source's tables.
#[test]
fn copies_only_read_volumes() {
    let (disk, entry) = made(SMALL);
    let mut m = Machine::new(disk, &entry);
    let fd = m.open("/v/f", CREATE).unwrap();
    m.write(fd, 0, b"data").unwrap();
    let mut copy = m.fs.clone();
    copy.only_read_volumes();
    assert!(!copy.shares_with(&m.fs));
    assert_eq!(copy.write(fd, b"copy", Some(0)), Err(Error::ReadOnly));
    assert_eq!(copy.unlink(None, b"/v/f", false), Err(Error::ReadOnly));
    m.write(fd, 0, b"more").unwrap();
    let mut read = [0; 4];
    assert_eq!(copy.read(fd, &mut read, Some(0)), Ok(4));
    assert_eq!(&read, b"more");

    let mut again = copy.clone();
    again.only_read_volumes();
    assert!(again.shares_with(&copy), "nothing left to change");
    let plain = Fs::new();
    let mut copy = plain.clone();
    copy.only_read_volumes();
    assert!(copy.shares_with(&plain));
}

/// Spec `volumes`: however large its cache, a volume begins a commit once
/// 32 MiB changed, all of it one state; what is written next waits for the
/// commit after.
#[test]
fn a_commit_begins_before_the_cache_is_full() {
    let shape = Shape {
        blocks: 1 << 14,
        cache: 1 << 15,
        ..SMALL
    };
    let (disk, entry) = made(shape);
    let mut m = Machine::started(disk, &entry);
    let fd = m.open("/v/large", CREATE).unwrap();
    let mut write = |i: u64| {
        let n = m.fs.write_with(fd, i * BLOCK as u64, BLOCK, |b| {
            b.fill(1);
            true
        });
        assert_eq!(n, Ok(Some(BLOCK)));
        m.volume.is_committing()
    };
    assert!((0..8192).all(|i| !write(i)));
    assert!(write(8192));
}
