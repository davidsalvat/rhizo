//! Families of forks over real page tables (design D1 and D2 of
//! `count-inherited-memory`), against a model of who maps which frame.

use super::tests::serial;
use super::*;
use crate::space;
use proptest::prelude::*;
use rhizo_hal::PhysicalMemory;
use rhizo_hal::testing::RecordingTlb;
use rhizo_mm::cow::Parked;
use rhizo_mm::paging::{Aarch64, EntryFormat, PageFlags, PageTable, X86_64};
use std::collections::{BTreeMap, BTreeSet};
use std::vec::Vec;

/// Memory that copies and clears only the words that are not zero.
#[derive(Default)]
struct Sparse(BTreeMap<u64, u64>);

impl Sparse {
    fn clear(&mut self, from: u64, len: u64) {
        while let Some((&at, _)) = self.0.range(from..from + len).next() {
            self.0.remove(&at);
        }
    }
}

impl PhysicalMemory for Sparse {
    fn read_u64(&self, phys: u64) -> u64 {
        self.0.get(&phys).copied().unwrap_or(0)
    }
    fn write_u64(&mut self, phys: u64, value: u64) {
        match value {
            0 => self.0.remove(&phys),
            _ => self.0.insert(phys, value),
        };
    }
    fn zero_frame(&mut self, frame: u64) {
        self.clear(frame, FRAME_SIZE);
    }
    fn copy(&mut self, from: u64, to: u64, len: u64) {
        self.clear(to, len);
        let words: Vec<_> = self
            .0
            .range(from..from + len)
            .map(|(k, v)| (*k, *v))
            .collect();
        self.0
            .extend(words.iter().map(|(at, v)| (at - from + to, *v)));
    }
}

/// Frames there are.
const FRAMES: u64 = 6000;
const LARGE_FRAMES: u64 = LARGE_PAGE_SIZE / FRAME_SIZE;

/// The machine's frames, counted a 4 KiB frame at a time, all whole
/// references to a 2 MiB page together as one to each of its frames.
#[derive(Default)]
struct Ram {
    refs: BTreeMap<u64, u32>,
    wholes: BTreeMap<u64, u32>,
    recycled: Vec<u64>,
    next: u64,
    /// Frames a neighbour without a limit holds.
    neighbour: u64,
    no_large: bool,
    /// 2 MiB pages cannot be split: a write copies them whole.
    no_split: bool,
    kept: BTreeSet<u64>,
}

impl Ram {
    fn free_frames(&self) -> u64 {
        FRAMES - self.refs.len() as u64 - self.neighbour
    }

    fn parts(page: u64) -> impl Iterator<Item = u64> {
        (0..LARGE_FRAMES).map(move |i| page + i * FRAME_SIZE)
    }

    fn take_small(&mut self) -> Option<u64> {
        if self.free_frames() == 0 {
            return None;
        }
        let phys = self.recycled.pop().unwrap_or_else(|| {
            self.next += FRAME_SIZE;
            self.next
        });
        self.refs.insert(phys, 1);
        Some(phys)
    }

    fn take_large(&mut self) -> Option<u64> {
        if self.no_large || self.free_frames() < LARGE_FRAMES {
            return None;
        }
        self.next += FRAME_SIZE;
        let page = (1 << 32) + self.next / FRAME_SIZE * LARGE_PAGE_SIZE;
        self.refs.extend(Ram::parts(page).map(|p| (p, 1)));
        self.wholes.insert(page, 1);
        Some(page)
    }

    /// A 2 MiB page that a join mapped whole again after a split (change
    /// `smaller-diffs`, design D1), held alone, is counted whole again, as
    /// the kernel counts it.
    fn whole_again(&mut self, page: u64, size: PageSize) {
        if size == PageSize::Large && !self.wholes.contains_key(&page) {
            assert!(Ram::parts(page).all(|p| self.refs[&p] == 1), "joined alone");
            self.wholes.insert(page, 1);
        }
    }

    /// Drops a reference to one frame; returns the frames that freed.
    fn drop_frame(&mut self, phys: u64) -> u64 {
        let refs = self.refs.get_mut(&phys).expect("a frame in use");
        *refs -= 1;
        if *refs > 0 {
            return 0;
        }
        self.refs.remove(&phys);
        if phys < 1 << 32 {
            self.recycled.push(phys); // not a part: those are not mapped again
        }
        1
    }
}

impl Frames for &mut Ram {
    fn alloc(&mut self) -> Option<u64> {
        (self.free_frames() > RESERVE.frames()).then(|| self.take_small())?
    }
    fn alloc_large(&mut self) -> Option<u64> {
        (self.free_frames() >= RESERVE.frames() + LARGE_FRAMES).then(|| self.take_large())?
    }
    fn alloc_set_aside(&mut self, size: PageSize, aside: &AtomicU64) -> Option<u64> {
        let phys = match size {
            PageSize::Small => self.take_small(),
            _ => self.take_large(),
        }?;
        aside.fetch_sub(size.bytes() / FRAME_SIZE, Ordering::Relaxed);
        Some(phys)
    }
    fn free(&mut self, phys: u64, size: PageSize) {
        self.release(phys, size, |_| ());
    }
    fn release(&mut self, phys: u64, size: PageSize, back: impl FnOnce(Option<u64>)) {
        self.whole_again(phys, size);
        let freed = match self.wholes.get_mut(&phys) {
            Some(n) if size == PageSize::Large && *n > 1 => {
                *n -= 1;
                0
            }
            Some(_) if size == PageSize::Large => {
                self.wholes.remove(&phys);
                Ram::parts(phys).map(|p| self.drop_frame(p)).sum()
            }
            _ => self.drop_frame(phys),
        };
        back((!self.kept.contains(&phys)).then_some(freed));
    }
    fn is_kept(&self, phys: u64) -> bool {
        self.kept.contains(&phys)
    }
    fn share(&mut self, phys: u64, size: PageSize) {
        self.whole_again(phys, size);
        let refs = match size {
            PageSize::Small => &mut self.refs,
            _ => &mut self.wholes,
        };
        *refs.get_mut(&phys).expect("a page in use") += 1;
    }
    fn is_shared(&self, phys: u64, size: PageSize) -> bool {
        match size {
            PageSize::Small => self.refs[&phys] > 1,
            _ => {
                self.wholes.get(&phys).is_some_and(|&n| n > 1)
                    || Ram::parts(phys).any(|p| self.refs[&p] > 1)
            }
        }
    }
    fn is_shared_run(&self, phys: u64, count: u64) -> bool {
        let page = phys & !(LARGE_PAGE_SIZE - 1);
        self.wholes.get(&page).is_some_and(|&n| n > 0)
            || (0..count).any(|i| {
                self.refs
                    .get(&(phys + i * FRAME_SIZE))
                    .is_some_and(|&n| n > 1)
            })
    }
    fn split(&mut self, phys: u64) -> bool {
        if self.no_split {
            return false;
        }
        self.whole_again(phys, PageSize::Large);
        match self.wholes.get_mut(&phys).expect("a whole page") {
            1 => {
                self.wholes.remove(&phys);
            }
            n => {
                *n -= 1;
                Ram::parts(phys).for_each(|p| *self.refs.get_mut(&p).unwrap() += 1);
            }
        }
        true
    }
}

const RW: PageFlags = PageFlags::USER
    .union(PageFlags::WRITABLE)
    .union(PageFlags::NO_EXECUTE);

/// Where 4 KiB pages are mapped (two in one table), then two 2 MiB pieces.
const SMALL: [u64; 3] = [0x40_0000, 0x40_1000, 0x80_0000_0000];
const LARGE: [u64; 2] = [0x4000_0000, 0x4020_0000];
/// Where cells write: in each page, and in several parts of the pieces, as
/// many as it takes to have one whole again.
fn place(at: usize) -> u64 {
    match at.checked_sub(SMALL.len()) {
        None => SMALL[at],
        Some(i) => LARGE[i % 2] + (i / 2) as u64 * 0x7000,
    }
}
const PLACES: usize = SMALL.len() + 2 * 12;

enum Memory<F: EntryFormat> {
    Mapped(PageTable<F>),
    Parked(Parked),
}

struct TestCell<F: EntryFormat> {
    memory: Memory<F>,
    meter: Meter,
    id: u32,
    /// The cell whose limit this one's came out of.
    parent: Option<u32>,
    family: u32,
}

struct Machine<F: EntryFormat> {
    mem: Sparse,
    ram: Ram,
    cells: Vec<TestCell<F>>,
    /// The kernel's page, mapped by any cell.
    cached: u64,
    kernel: PageTable<F>,
    ids: u32,
}

#[derive(Debug, Clone)]
enum Op {
    Root(u64),
    Map(usize),
    MapCached(usize),
    MapLarge(usize),
    /// Maps a 2 MiB piece clean, as a tracked save leaves it (change
    /// `smaller-diffs`, design D1): its first write splits it.
    MapClean(usize),
    Write(usize),
    /// Writes twelve parts of one piece, which makes it whole again.
    WriteMuch(usize),
    /// Writes forty parts of one piece: a clean one split is joined.
    WriteMost(usize),
    Unmap(usize),
    UnmapLarge(usize),
    /// A copy by the host, this much above what it counts from the start.
    Fork(u64),
    /// A copy the cell asks for.
    Carve(u64),
    End,
    Suspend,
    Resume,
    /// Changes a limit to this much above the count, or removes it.
    Limit(Option<u64>),
    /// A neighbour takes all it may, or gives it back.
    Neighbour(bool),
    /// No 2 MiB block is free, or some are.
    NoLarge(bool),
}

fn op() -> impl Strategy<Value = Op> {
    // Often exactly at the limit.
    let room = || prop_oneof![Just(0u64), Just(1), 2..40u64, 500..1200u64];
    prop_oneof![
        1 => (0..1500u64).prop_map(Op::Root),
        3 => (0..SMALL.len()).prop_map(Op::Map),
        2 => (0..SMALL.len()).prop_map(Op::MapCached),
        4 => (0..2usize).prop_map(Op::MapLarge),
        3 => (0..2usize).prop_map(Op::MapClean),
        10 => (0..PLACES).prop_map(Op::Write),
        2 => (0..2usize).prop_map(Op::WriteMuch),
        2 => (0..2usize).prop_map(Op::WriteMost),
        2 => (0..SMALL.len()).prop_map(Op::Unmap),
        2 => (0..2usize).prop_map(Op::UnmapLarge),
        4 => room().prop_map(Op::Fork),
        4 => room().prop_map(Op::Carve),
        2 => Just(Op::End),
        1 => Just(Op::Suspend),
        3 => Just(Op::Resume),
        2 => proptest::option::weighted(0.9, room()).prop_map(Op::Limit),
        3 => any::<bool>().prop_map(Op::Neighbour),
        1 => any::<bool>().prop_map(Op::NoLarge),
    ]
}

impl<F: EntryFormat> Machine<F> {
    fn new() -> Self {
        let (mut mem, mut ram) = (Sparse::default(), Ram::default());
        let kernel = PageTable::new(&mut mem, &mut || (&mut ram).alloc()).unwrap();
        let cached = (&mut ram).alloc().unwrap();
        ram.kept.insert(cached);
        Self {
            mem,
            ram,
            cells: Vec::new(),
            cached,
            kernel,
            ids: 0,
        }
    }

    /// What the host may promise a new cell.
    fn unpromised(&self) -> u64 {
        self.ram.free_frames() - RESERVE.frames()
    }

    /// Runs `op` on cell `c` if it is there and not suspended, with its
    /// frames, metered.
    fn with<R>(
        &mut self,
        c: usize,
        op: impl FnOnce(&PageTable<F>, &mut Sparse, &mut Metered<'_, &mut Ram>) -> R,
    ) -> Option<R> {
        let cell = self.cells.get(c)?;
        let Memory::Mapped(pt) = &cell.memory else {
            return None;
        };
        let mut frames = Metered {
            frames: &mut self.ram,
            meter: &cell.meter,
        };
        Some(op(pt, &mut self.mem, &mut frames))
    }

    /// Runs `op`, on a cell picked by `c` among those there are.
    fn step(&mut self, c: usize, op: &Op) {
        let c = c % self.cells.len().max(1);
        let tlb = &mut RecordingTlb::default();
        let limited = |m: &Meter| m.limit() < Quota::NONE.frames();
        // Whether a cell has `n` frames of its limit left.
        let has = |s: &Self, c: usize, n| {
            let meter = &s.cells[c].meter;
            limited(meter) && meter.used() + n <= meter.limit()
        };
        match *op {
            Op::Root(limit) if self.cells.len() < 6 && limit < self.unpromised() => {
                let meter = Meter::family(limit + 1);
                let mut frames = Metered {
                    frames: &mut self.ram,
                    meter: &meter,
                };
                let pt = PageTable::new(&mut self.mem, &mut || frames.alloc()).unwrap();
                self.join(Memory::Mapped(pt), meter, None, None);
            }
            Op::Map(a) => {
                let done = self.with(c, |pt, mem, frames| {
                    pt.translate(mem, SMALL[a]).is_some()
                        || space::map_anonymous(pt, mem, tlb, frames, SMALL[a], FRAME_SIZE, RW)
                            .is_ok()
                });
                if done == Some(false) {
                    assert!(!has(self, c, 4), "a page within the limit");
                }
            }
            Op::MapCached(a) => {
                let cached = self.cached;
                let done = self.with(c, |pt, mem, frames| {
                    let page = &mut |_, _: &mut Sparse, f: &mut Metered<'_, &mut Ram>| {
                        f.share(cached, PageSize::Small);
                        Some(cached)
                    };
                    pt.translate(mem, SMALL[a]).is_some()
                        || space::map_frames(pt, mem, tlb, frames, SMALL[a], FRAME_SIZE, RW, page)
                            .is_ok()
                });
                if done == Some(false) {
                    assert!(!has(self, c, 3), "tables within the limit");
                }
            }
            Op::MapLarge(a) => {
                let done = self.with(c, |pt, mem, frames| {
                    pt.translate(mem, LARGE[a]).is_some()
                        || space::map_anonymous(pt, mem, tlb, frames, LARGE[a], LARGE_PAGE_SIZE, RW)
                            .is_ok()
                });
                if done == Some(false) {
                    assert!(!has(self, c, 515), "2 MiB within the limit");
                }
            }
            Op::MapClean(a) => {
                let clean = PageFlags::USER | PageFlags::NO_EXECUTE | PageFlags::CLEAN;
                let done = self.with(c, |pt, mem, frames| {
                    pt.translate(mem, LARGE[a]).is_some()
                        || space::map_anonymous(
                            pt,
                            mem,
                            tlb,
                            frames,
                            LARGE[a],
                            LARGE_PAGE_SIZE,
                            clean,
                        )
                        .is_ok()
                });
                if done == Some(false) {
                    assert!(!has(self, c, 515), "2 MiB within the limit");
                }
            }
            Op::Write(a) => self.write(c, place(a)),
            Op::WriteMost(a) => (0..40).for_each(|i| self.write(c, LARGE[a] + i * 0x3000)),
            Op::WriteMuch(a) => (0..12).for_each(|i| self.write(c, LARGE[a] + i * 0x7000)),
            Op::Unmap(a) => {
                self.with(c, |pt, mem, frames| {
                    space::unmap(pt, mem, tlb, frames, SMALL[a], FRAME_SIZE).expect("unmapped")
                });
            }
            Op::UnmapLarge(a) => {
                self.with(c, |pt, mem, frames| {
                    space::unmap(pt, mem, tlb, frames, LARGE[a], LARGE_PAGE_SIZE)
                        .expect("unmapped");
                });
            }
            Op::Fork(more) | Op::Carve(more) if self.cells.len() < 6 => {
                let Some(source) = self.cells.get(c) else {
                    return;
                };
                let Memory::Mapped(pt) = &source.memory else {
                    return;
                };
                let limit = source.meter.used() + more;
                let host = matches!(op, Op::Fork(..));
                if host && limit > self.unpromised() {
                    return;
                }
                let (reserve, free) = (RESERVE.frames(), self.ram.free_frames());
                let meter = match host {
                    true => source.meter.fork(limit),
                    false if !limited(&source.meter) => return,
                    false => {
                        let below = source.meter.carve(source.meter.used() - 1);
                        assert!(below.is_none(), "a child that starts past its limit");
                        source.meter.carve(limit)
                    }
                };
                let Some(meter) = meter else {
                    assert!(!has(self, c, limit), "a child within the limit");
                    assert_eq!(RESERVE.frames(), reserve);
                    return;
                };
                let mut frames = Metered {
                    frames: &mut self.ram,
                    meter: &meter,
                };
                let copy = pt.fork_lower_half(&mut self.mem, &mut frames).unwrap();
                let (id, family) = (source.id, source.family);
                self.join(
                    Memory::Mapped(copy),
                    meter,
                    (!host).then_some(id),
                    Some(family),
                );
                assert_eq!(self.ram.free_frames(), free - 1, "a fork takes its root");
            }
            Op::End if c < self.cells.len() => self.end(self.cells[c].id),
            Op::Suspend if c < self.cells.len() => {
                let cell = self.cells.remove(c);
                let memory = match cell.memory {
                    Memory::Mapped(pt) => {
                        let mut frames = Metered {
                            frames: &mut self.ram,
                            meter: &cell.meter,
                        };
                        let list = pt.park(&mut self.mem, &mut frames).ok();
                        Memory::Parked(list.expect("parked"))
                    }
                    parked => parked,
                };
                self.cells.insert(c, TestCell { memory, ..cell });
            }
            Op::Resume if c < self.cells.len() => {
                let cell = self.cells.remove(c);
                let memory = match cell.memory {
                    Memory::Parked(list) => {
                        let mut frames = Metered {
                            frames: &mut self.ram,
                            meter: &cell.meter,
                        };
                        let pt = list.unpark(&mut self.mem, &mut frames, &self.kernel);
                        match pt {
                            Ok(pt) => Memory::Mapped(pt),
                            Err((list, _)) => {
                                assert!(!limited(&cell.meter), "resumed within its limit");
                                Memory::Parked(list)
                            }
                        }
                    }
                    mapped => mapped,
                };
                self.cells.insert(c, TestCell { memory, ..cell });
            }
            Op::Limit(room) => {
                let Some(cell) = self.cells.get(c) else {
                    return;
                };
                let children = self.cells.iter().any(|x| x.parent == Some(cell.id));
                let suspended = matches!(cell.memory, Memory::Parked(_));
                if cell.parent.is_some() || children || suspended {
                    // The tree's to change, a limit others came out of, or
                    // one that must leave room for the cell's own tables.
                    return;
                }
                let used = cell.meter.used();
                match room {
                    None => cell.meter.set_limit(Quota::NONE.frames()),
                    Some(room) if held(used, cell.meter.limit()) + self.unpromised() >= room => {
                        cell.meter.set_limit(used + room);
                    }
                    _ => {}
                }
            }
            Op::Neighbour(true) => self.ram.neighbour += self.unpromised(),
            Op::Neighbour(false) => self.ram.neighbour = 0,
            Op::NoLarge(none) => self.ram.no_large = none,
            _ => {}
        }
    }

    /// A write is refused only for a page of nobody's, at the limit, or to a
    /// cell without a limit.
    fn write(&mut self, c: usize, at: u64) {
        let cached = self.cached;
        let tlb = &mut RecordingTlb::default();
        let refused = self.with(c, |pt, mem, frames| {
            let page = pt.translate(mem, at)?;
            (pt.resolve_write(mem, frames, tlb, at) != Ok(true)).then_some(page.phys)
        });
        if let Some(Some(phys)) = refused {
            let meter = &self.cells[c].meter;
            let full = phys == cached && meter.used() == meter.limit();
            assert!(
                full || meter.limit() == Quota::NONE.frames(),
                "a write to {at:#x}"
            );
        }
    }

    fn join(&mut self, memory: Memory<F>, meter: Meter, parent: Option<u32>, family: Option<u32>) {
        self.ids += 1;
        self.cells.push(TestCell {
            memory,
            meter,
            id: self.ids,
            parent,
            family: family.unwrap_or(self.ids),
        });
    }

    /// Ends a cell and, first, those whose limits came out of its own.
    fn end(&mut self, id: u32) {
        while let Some(child) = self.cells.iter().find(|x| x.parent == Some(id)) {
            self.end(child.id);
        }
        let at = self.cells.iter().position(|x| x.id == id).unwrap();
        let cell = self.cells.remove(at);
        let mut frames = Metered {
            frames: &mut self.ram,
            meter: &cell.meter,
        };
        match cell.memory {
            Memory::Mapped(pt) => pt.destroy_lower_half(&mut self.mem, &mut frames),
            Memory::Parked(list) => list.release::<F>(&mut self.mem, &mut frames),
        }
        if let Some(parent) = cell.parent {
            let parent = self.cells.iter().find(|x| x.id == parent).unwrap();
            cell.meter.end_into(&parent.meter);
        }
    }

    /// The frames a cell maps that somebody counts, and what they count.
    fn mapped(&self, cell: &TestCell<F>) -> (BTreeSet<u64>, u64) {
        let (mut frames, mut count) = (BTreeSet::new(), 0);
        let mut entries: Vec<(u64, u32)> = Vec::new();
        match &cell.memory {
            Memory::Mapped(pt) => entries.push((F::table(pt.root()), 4)),
            Memory::Parked(list) => entries.extend(list.entries().map(|(_, l, e)| (e, l))),
        }
        while let Some((entry, level)) = entries.pop() {
            let at = F::address(entry);
            if level < 4 && F::is_leaf(entry, level) {
                if level == 1 {
                    frames.extend(Ram::parts(at));
                    count += LARGE_COUNT;
                } else if !self.ram.kept.contains(&at) {
                    frames.insert(at);
                    count += 1;
                }
                continue;
            }
            frames.insert(at);
            count += 1;
            let words = self.mem.0.range(at..at + FRAME_SIZE);
            entries.extend(words.map(|(_, &e)| (e, level - 1)));
        }
        (frames, count)
    }

    /// Counts, pots and the reserve against who maps what.
    fn check(&self) {
        let mut pots: BTreeMap<u32, (i64, BTreeSet<u64>, i64)> = BTreeMap::new();
        let mut reserve = 0;
        let mut subtrees: BTreeMap<u32, (BTreeSet<u64>, u64)> = BTreeMap::new();
        for cell in &self.cells {
            let (frames, count) = self.mapped(cell);
            assert_eq!(cell.meter.used(), count, "the count of cell {}", cell.id);
            assert!(count <= cell.meter.limit(), "past its limit");
            reserve += held(count, cell.meter.limit()) as i64;
            let mut root = cell;
            while let Some(parent) = root.parent {
                root = self.cells.iter().find(|x| x.id == parent).unwrap();
            }
            let tree = subtrees.entry(root.id).or_default();
            tree.0.extend(&frames);
            tree.1 = tree.1.saturating_add(cell.meter.limit());
            let pot = cell.meter.pot.as_ref().unwrap().0.load(Ordering::Relaxed);
            let family = pots.entry(cell.family).or_insert((pot, BTreeSet::new(), 0));
            family.1.extend(frames);
            family.2 += count as i64;
        }
        let mut in_use = 2; // the kernel's table and cached page
        for (family, (pot, frames, counted)) in pots {
            in_use += frames.len() as u64;
            assert_eq!(pot, counted - frames.len() as i64, "the pot of {family}");
            reserve += pot;
        }
        for (root, (frames, limits)) in subtrees {
            assert!(frames.len() as u64 <= limits, "the subtree of {root}");
        }
        assert_eq!(RESERVE.frames() as i64, reserve, "the reserve");
        assert_eq!(self.ram.refs.len() as u64, in_use, "frames nobody maps");
        assert!(RESERVE.frames() <= self.ram.free_frames(), "promised twice");
    }
}

fn run<F: EntryFormat>(ops: &[(usize, Op)], no_split: bool) {
    let _serial = serial();
    RESERVE.0.store(0, Ordering::Relaxed); // whatever a failed case left
    let mut m = Machine::<F>::new();
    m.ram.no_split = no_split;
    m.step(0, &Op::Root(1200));
    m.step(0, &Op::MapLarge(0));
    for (c, op) in ops {
        m.step(*c, op);
        m.check();
    }
    while let Some(cell) = m.cells.first() {
        m.end(cell.id);
        m.check();
    }
    assert_eq!(RESERVE.frames(), 0);
}

/// A shared 2 MiB page that cannot be split, and no block to copy it to: a
/// copy in 4 KiB pages, also by a cell at its limit.
#[test]
fn a_page_copied_in_small_pages_comes_out_of_the_pot() {
    let ops = [
        Op::Fork(0),
        Op::NoLarge(true),
        Op::Neighbour(true),
        Op::Write(SMALL.len()),
    ];
    run::<Aarch64>(&ops.clone().map(|op| (1, op)), true);
    run::<X86_64>(&ops.map(|op| (1, op)), true);
}

/// A page only the cell and a snapshot hold is copied while the snapshot
/// goes (design D6): the frame the copy took from the pot comes back with
/// the old page.
#[test]
fn a_copy_for_nothing_goes_back_to_the_pot() {
    let _serial = serial();
    RESERVE.0.store(0, Ordering::Relaxed);
    let mut ram = Ram::default();
    let cell = Meter::family(4);
    let mut cells = Metered {
        frames: &mut ram,
        meter: &cell,
    };
    let (_root, page) = (cells.alloc().unwrap(), cells.alloc().unwrap());
    let snapshot = cell.fork(4).unwrap(); // counts the page
    cells.share(page, PageSize::Small);
    let promised = RESERVE.frames();
    let _copy = cells.alloc_copy(page, PageSize::Small).unwrap();
    let mut theirs = Metered {
        frames: &mut *cells.frames,
        meter: &snapshot,
    };
    theirs.free(page, PageSize::Small);
    let mut cells = Metered {
        frames: &mut ram,
        meter: &cell,
    };
    cells.free_copied(page, PageSize::Small);
    assert!(!ram.refs.contains_key(&page));
    assert_eq!((cell.used(), snapshot.used()), (2, 0));
    let pot = cell.pot.as_ref().unwrap().0.load(Ordering::Relaxed);
    assert_eq!(pot, 0, "one page, one cell");
    assert_eq!(RESERVE.frames(), promised, "2 and 4 left of the limits");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn a_family_counts_what_it_maps_aarch64(
        ops in proptest::collection::vec((any::<usize>(), op()), 1..80),
        no_split in proptest::bool::weighted(0.2),
    ) {
        run::<Aarch64>(&ops, no_split);
    }

    #[test]
    fn a_family_counts_what_it_maps_x86_64(
        ops in proptest::collection::vec((any::<usize>(), op()), 1..80),
        no_split in proptest::bool::weighted(0.2),
    ) {
        run::<X86_64>(&ops, no_split);
    }
}
