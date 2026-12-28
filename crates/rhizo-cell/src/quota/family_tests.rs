//! Families of forks over real page tables (design D1 to D3 of
//! `count-inherited-memory`), against a model of who maps which frame.

use super::tests::serial;
use super::*;
use crate::space;
use core::cell::RefCell;
use proptest::prelude::*;
use rhizo_hal::PhysicalMemory;
use rhizo_hal::testing::RecordingTlb;
use rhizo_mm::cow::Parked;
use rhizo_mm::paging::{Aarch64, EntryFormat, MapError, PageFlags, PageTable, X86_64};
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
#[derive(Default, Clone)]
struct Ram {
    refs: BTreeMap<u64, u32>,
    wholes: BTreeMap<u64, u32>,
    recycled: Vec<u64>,
    /// 2 MiB pages of which every part is free again.
    recycled_large: Vec<u64>,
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
        let page = self.recycled_large.pop().unwrap_or_else(|| {
            self.next += FRAME_SIZE;
            (1 << 32) + self.next / FRAME_SIZE * LARGE_PAGE_SIZE
        });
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
        self.kept.remove(&phys);
        if phys < 1 << 32 {
            self.recycled.push(phys);
        } else {
            // A part is not mapped again before its whole page is free.
            let page = phys & !(LARGE_PAGE_SIZE - 1);
            if Ram::parts(page).all(|p| !self.refs.contains_key(&p)) {
                self.recycled_large.push(page);
            }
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
        let kept = self.is_kept(phys);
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
        back((!kept).then_some(freed));
    }
    fn is_kept(&self, phys: u64) -> bool {
        self.kept.contains(&phys)
    }
    fn keep(&mut self, phys: u64, size: PageSize) {
        let page = phys & !(LARGE_PAGE_SIZE - 1);
        match size {
            PageSize::Small if !self.wholes.contains_key(&page) => self.kept.extend([phys]),
            _ => self.kept.extend(Ram::parts(page)),
        }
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
const RO: PageFlags = PageFlags::USER.union(PageFlags::NO_EXECUTE);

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
    role: Role,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Role {
    /// Its meter is of a family.
    Member,
    /// A template that is a member of its family.
    Template,
    /// A cell that never had a limit: its meter is of no family.
    Free,
    /// A template whose pages are the host's.
    Hosted,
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
    /// The first cell of a program without a limit.
    Free,
    /// Makes a cell a template, which does not run any more.
    Freeze,
    /// The first limit of a cell, this much above what it counts.
    First(u64),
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
    /// Unmaps some 4 KiB pages of a 2 MiB piece, from one on (change
    /// `add-bun-workload`): a page still whole is split.
    UnmapPart(usize, u64, u64),
    /// Makes some 4 KiB pages of a piece read only, or writable.
    ProtectPart(usize, u64, u64, bool),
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
        1 => Just(Op::Free),
        1 => Just(Op::Freeze),
        2 => room().prop_map(Op::First),
        3 => (0..SMALL.len()).prop_map(Op::Map),
        2 => (0..SMALL.len()).prop_map(Op::MapCached),
        4 => (0..2usize).prop_map(Op::MapLarge),
        3 => (0..2usize).prop_map(Op::MapClean),
        10 => (0..PLACES).prop_map(Op::Write),
        2 => (0..2usize).prop_map(Op::WriteMuch),
        2 => (0..2usize).prop_map(Op::WriteMost),
        2 => (0..SMALL.len()).prop_map(Op::Unmap),
        2 => (0..2usize).prop_map(Op::UnmapLarge),
        3 => (0..2usize, 0..LARGE_FRAMES, 1..40u64).prop_map(|(a, i, n)| Op::UnmapPart(a, i, n)),
        3 => (0..2usize, 0..LARGE_FRAMES, 1..40u64, any::<bool>())
            .prop_map(|(a, i, n, w)| Op::ProtectPart(a, i, n, w)),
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
        if matches!(cell.role, Role::Template | Role::Hosted) {
            return None;
        }
        let Memory::Mapped(pt) = &cell.memory else {
            return None;
        };
        let mut frames = Metered::<_> {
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
                let mut frames = Metered::<_> {
                    frames: &mut self.ram,
                    meter: &meter,
                };
                let pt = PageTable::new(&mut self.mem, &mut || frames.alloc()).unwrap();
                self.join(Memory::Mapped(pt), meter, None, None, Role::Member);
            }
            Op::Free if self.cells.len() < 6 && self.unpromised() > 0 => {
                let mut ram = &mut self.ram;
                let pt = PageTable::new(&mut self.mem, &mut || ram.alloc()).unwrap();
                let meter = Meter::new(1, Quota::NONE.frames());
                self.join(Memory::Mapped(pt), meter, None, None, Role::Free);
            }
            Op::Freeze => {
                let children = |id| self.cells.iter().any(|x| x.parent == Some(id));
                let Some(cell) = self.cells.get(c) else {
                    return;
                };
                let Memory::Mapped(pt) = &cell.memory else {
                    return;
                };
                if matches!(cell.role, Role::Template | Role::Hosted) {
                    return;
                }
                // A child's limit goes back when the template does.
                let member = cell.parent.is_some() || children(cell.id);
                let hosted = !member && cell.meter.freeze(pt, &self.mem, &mut &mut self.ram);
                if hosted {
                    assert_eq!((cell.meter.used(), cell.meter.limit()), (0, 0));
                }
                self.cells[c].role = match hosted {
                    true => Role::Hosted,
                    false => Role::Template,
                };
            }
            Op::First(room) => {
                let (unpromised, ids) = (self.unpromised(), self.ids + 1);
                let Some(cell) = self.cells.get(c).filter(|x| x.role == Role::Free) else {
                    return;
                };
                // The most it can count, and hold in the pot.
                let most = self.mapped(cell).1;
                if most + room > unpromised {
                    return;
                }
                let cell = &mut self.cells[c];
                let Memory::Mapped(pt) = &cell.memory else {
                    return;
                };
                // Its limit came before the fork that starts the family, or
                // comes with it.
                let limited = room % 2 == 1;
                if limited {
                    cell.meter.set_limit(most + room);
                }
                let mut own = Own::default();
                pt.for_each_held(
                    &self.mem,
                    &mut &mut self.ram,
                    &mut |f, phys, size, shared| {
                        own.see(f, phys, size, shared);
                    },
                );
                cell.meter.start_family(&own);
                if !limited {
                    cell.meter.set_limit(cell.meter.used() + room);
                }
                (cell.role, cell.family) = (Role::Member, ids);
                self.ids = ids;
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
                            != Err(MapError::OutOfFrames) // or some of it is mapped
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
                        ) != Err(MapError::OutOfFrames)
                });
                if done == Some(false) {
                    assert!(!has(self, c, 515), "2 MiB within the limit");
                }
            }
            Op::Write(a) => self.write(c, place(a)),
            Op::WriteMost(a) => (0..40).for_each(|i| self.write(c, LARGE[a] + i * 0x3000)),
            Op::WriteMuch(a) => (0..12).for_each(|i| self.write(c, LARGE[a] + i * 0x7000)),
            Op::Unmap(a) => self.unmap(c, SMALL[a], FRAME_SIZE),
            Op::UnmapLarge(a) => self.unmap(c, LARGE[a], LARGE_PAGE_SIZE),
            Op::UnmapPart(a, i, n) => {
                let n = n.min(LARGE_FRAMES - i);
                self.unmap(c, LARGE[a] + i * FRAME_SIZE, n * FRAME_SIZE);
            }
            Op::ProtectPart(a, i, n, writable) if !self.cells.is_empty() => {
                let n = n.min(LARGE_FRAMES - i);
                let (at, len) = (LARGE[a] + i * FRAME_SIZE, n * FRAME_SIZE);
                let need = self.of_its_own(c, at);
                let flags = if writable { RW } else { RO };
                let done = self.with(c, |pt, mem, frames| {
                    space::protect(pt, mem, tlb, frames, at, len, flags)
                });
                if done == Some(Err(space::ProtectError::OutOfMemory)) && !self.stays_whole(c, at) {
                    self.refused_for(c, need, "an mprotect", at);
                }
            }
            Op::Fork(more) | Op::Carve(more) if self.cells.len() < 6 => {
                let Some(source) = self.cells.get(c) else {
                    return;
                };
                let Memory::Mapped(pt) = &source.memory else {
                    return;
                };
                let host = matches!(op, Op::Fork(..));
                if matches!(source.role, Role::Free | Role::Hosted) {
                    if host {
                        self.copy(c, more);
                    }
                    return;
                }
                if !host && source.role == Role::Template {
                    return; // it asks for nothing
                }
                let limit = source.meter.used() + more;
                if host && limit > self.unpromised() {
                    return;
                }
                let free = self.ram.free_frames();
                let own = source.meter.limit();
                // What the kernel asks before it makes the child.
                let fits = match host {
                    true => true,
                    false if !limited(&source.meter) => return,
                    false => source.meter.used() + limit <= own,
                };
                if !fits {
                    return;
                }
                let (meter, more) = source.meter.fork().expect("of a family");
                let left = match host {
                    true => 0,
                    false => source.meter.move_limit(own - limit),
                };
                RESERVE.add(more + left + meter.move_limit(limit));
                let mut frames = Metered::<_> {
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
                    Role::Member,
                );
                assert_eq!(self.ram.free_frames(), free - 1, "a fork takes its root");
            }
            Op::End if c < self.cells.len() => self.end(self.cells[c].id),
            Op::Suspend if c < self.cells.len() => {
                let cell = self.cells.remove(c);
                let memory = match cell.memory {
                    Memory::Mapped(pt) => {
                        let mut frames = Metered::<_> {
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
                        let tables = 1 + 3 * list.entries().count() as u64;
                        let mut frames = Metered::<_> {
                            frames: &mut self.ram,
                            meter: &cell.meter,
                        };
                        let pt = list.unpark(&mut self.mem, &mut frames, &self.kernel);
                        match pt {
                            Ok(pt) => Memory::Mapped(pt),
                            Err((list, _)) => {
                                // Tables that were the host's are its own now.
                                let fits = cell.meter.used() + tables <= cell.meter.limit();
                                assert!(
                                    !(limited(&cell.meter) && fits),
                                    "resumed within its limit"
                                );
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
                if cell.parent.is_some() || children || suspended || cell.role != Role::Member {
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

    /// A copy the host makes of a cell that counts nothing: one more without
    /// a limit, or of a template whose pages are the host's, with a limit of
    /// `more` beside the root table.
    fn copy(&mut self, c: usize, more: u64) {
        let hosted = self.cells[c].role == Role::Hosted;
        if self.unpromised() <= if hosted { more } else { 0 } {
            return;
        }
        let meter = match hosted {
            true => Meter::family(1 + more),
            false => Meter::new(0, Quota::NONE.frames()),
        };
        let Memory::Mapped(pt) = &self.cells[c].memory else {
            return;
        };
        let mut frames = Metered::<_> {
            frames: &mut self.ram,
            meter: &meter,
        };
        let copy = pt.fork_lower_half(&mut self.mem, &mut frames).unwrap();
        assert_eq!(meter.used(), 1, "its root table");
        let role = if hosted { Role::Member } else { Role::Free };
        self.join(Memory::Mapped(copy), meter, None, None, role);
    }

    /// The frames cell `c` needs of its own limit to change what is at
    /// `at`: for the tables and the page on the way that are the host's,
    /// which it copies.
    fn of_its_own(&self, c: usize, at: u64) -> u64 {
        let Memory::Mapped(pt) = &self.cells[c].memory else {
            return 0;
        };
        let (mut table, mut need) = (pt.root(), 0);
        for level in (0..4).rev() {
            let entry = self
                .mem
                .read_u64(table + (at >> (12 + 9 * level) & 511) * 8);
            if !F::is_valid(entry) {
                break;
            }
            let next = F::address(entry);
            let kept = self.ram.kept.contains(&next);
            if F::is_leaf(entry, level) {
                return need
                    + match level {
                        _ if !kept => 0,
                        0 => 1,
                        _ if self.ram.no_split => LARGE_COUNT,
                        _ => 2, // the table of the split, and the piece
                    };
            }
            need += u64::from(kept);
            table = next;
        }
        need
    }

    /// A write is refused only for want of room for copies of what is the
    /// host's, or to a cell without a limit.
    fn write(&mut self, c: usize, at: u64) {
        let tlb = &mut RecordingTlb::default();
        if self.cells.is_empty() {
            return;
        }
        let need = self.of_its_own(c, at);
        let refused = self.with(c, |pt, mem, frames| {
            pt.translate(mem, at)?;
            let done = pt.resolve_write(mem, frames, tlb, at);
            if done == Ok(false) {
                let page = pt.leaf_or_hole(mem, true, at);
                let writes = |f: PageFlags| f.is_writable() || f.contains(PageFlags::COPY_ON_WRITE);
                assert!(page.is_ok_and(|(_, f)| !writes(f)), "refused");
            }
            Some(done.is_err())
        });
        if refused == Some(Some(true)) {
            self.refused_for(c, need, "a write", at);
        }
    }

    /// As a write, but of the page itself no copy is made.
    fn unmap(&mut self, c: usize, at: u64, len: u64) {
        let tlb = &mut RecordingTlb::default();
        if self.cells.is_empty() {
            return;
        }
        let need = self.of_its_own(c, at);
        let done = self.with(c, |pt, mem, frames| {
            space::unmap(pt, mem, tlb, frames, at, len).is_ok()
        });
        if done == Some(false) && !(len < LARGE_PAGE_SIZE && self.stays_whole(c, at)) {
            self.refused_for(c, need, "an unmap", at);
        }
    }

    /// Whether part of the page at `at` cannot be changed for want of a
    /// split: it is still whole.
    fn stays_whole(&self, c: usize, at: u64) -> bool {
        let Memory::Mapped(pt) = &self.cells[c].memory else {
            return false;
        };
        let page = pt.translate(&self.mem, at);
        self.ram.no_split && page.is_some_and(|t| t.size == PageSize::Large)
    }

    fn refused_for(&self, c: usize, need: u64, what: &str, at: u64) {
        let meter = &self.cells[c].meter;
        let (used, limit) = (meter.used(), meter.limit());
        let short = need > 0 && used + need > limit;
        assert!(
            short || limit == Quota::NONE.frames(),
            "{what} at {at:#x}: {used} of {limit}, {need} of its own"
        );
    }

    fn join(
        &mut self,
        memory: Memory<F>,
        meter: Meter,
        parent: Option<u32>,
        family: Option<u32>,
        role: Role,
    ) {
        self.ids += 1;
        self.cells.push(TestCell {
            memory,
            meter,
            id: self.ids,
            parent,
            family: family.unwrap_or(self.ids),
            role,
        });
    }

    /// Ends a cell and, first, those whose limits came out of its own.
    fn end(&mut self, id: u32) {
        while let Some(child) = self.cells.iter().find(|x| x.parent == Some(id)) {
            self.end(child.id);
        }
        let at = self.cells.iter().position(|x| x.id == id).unwrap();
        let cell = self.cells.remove(at);
        let mut frames = Metered::<_> {
            frames: &mut self.ram,
            meter: &cell.meter,
        };
        match cell.memory {
            Memory::Mapped(pt) => pt.destroy_lower_half(&mut self.mem, &mut frames),
            Memory::Parked(list) => list.release::<F>(&mut self.mem, &mut frames),
        }
        if let Some(parent) = cell.parent {
            let parent = self.cells.iter().find(|x| x.id == parent).unwrap();
            let limit = parent.meter.limit() + cell.meter.limit();
            let aside = cell.meter.end() as i64;
            RESERVE.add(parent.meter.move_limit(limit) - aside);
        }
    }

    /// The frames a cell maps that somebody counts, what they count, and all
    /// it maps.
    fn mapped(&self, cell: &TestCell<F>) -> (BTreeSet<u64>, u64, BTreeSet<u64>) {
        let (mut frames, mut count, mut all) = (BTreeSet::new(), 0, BTreeSet::new());
        let mut entries: Vec<(u64, u32)> = Vec::new();
        match &cell.memory {
            Memory::Mapped(pt) => entries.push((F::table(pt.root()), 4)),
            Memory::Parked(list) => entries.extend(list.entries().map(|(_, l, e)| (e, l))),
        }
        while let Some((entry, level)) = entries.pop() {
            let at = F::address(entry);
            let leaf = level < 4 && F::is_leaf(entry, level);
            let large = leaf && level == 1;
            let parts = if large { LARGE_FRAMES } else { 1 };
            let parts = || Ram::parts(at).take(parts as usize);
            all.extend(parts());
            if !self.ram.kept.contains(&at) {
                frames.extend(parts());
                count += if large { LARGE_COUNT } else { 1 };
            }
            if leaf {
                continue;
            }
            let words = self.mem.0.range(at..at + FRAME_SIZE);
            entries.extend(words.map(|(_, &e)| (e, level - 1)));
        }
        (frames, count, all)
    }

    /// The cells `moves` names leave their domain, with as much memory as
    /// they are found to need set aside, and a neighbour taking all else at
    /// every step: each has private copies in the end.
    fn leave_domain(&mut self, moves: u32) {
        let limited = |m: &Meter| m.limit() < Quota::NONE.frames();
        let needs = |s: &Self, c: usize| {
            let Memory::Mapped(pt) = &s.cells[c].memory else {
                return None;
            };
            let cached = s.cached;
            let needs = pt.copy_needs(&s.mem, &&mut Ram::clone(&s.ram), &mut |p| p == cached);
            let (shared, need, tables) = needs;
            (shared && s.cells[c].role != Role::Hosted).then_some((need, tables))
        };
        let mut leaving = Vec::new();
        let (mut most, mut total) = (0, 0);
        for c in 0..self.cells.len() {
            let meter = &self.cells[c].meter;
            let Some((need, tables)) = (moves >> c & 1 == 1).then(|| needs(self, c)).flatten()
            else {
                continue;
            };
            let Some(own) = meter.room_for(need, tables) else {
                continue; // refused: past its limit
            };
            if limited(meter) {
                most = most.max(need - own);
                leaving.insert(0, c);
            } else {
                total += need;
                leaving.push(c);
            }
        }
        let mut aside = CopyRoom::default();
        let free = self.unpromised();
        let admit = |frames: u64| {
            let fits = frames <= free;
            RESERVE.add(if fits { frames as i64 } else { 0 });
            fits
        };
        if !aside.up_to(most.max(total), admit) {
            return;
        }
        for c in leaving {
            self.ram.neighbour += self.unpromised();
            let Some((need, tables)) = needs(self, c) else {
                continue; // those it shared with have their own by now
            };
            let (mem, ram, cached) = (&mut self.mem, RefCell::new(&mut self.ram), self.cached);
            let cell = &mut self.cells[c];
            let Memory::Mapped(old) = &cell.memory else {
                unreachable!("found mapped");
            };
            let old = PageTable::<F>::from_root(old.root());
            let own = cell
                .meter
                .room_for(need, tables)
                .expect("its limit holds it");
            assert!(aside.up_to(need - own, |_| false), "enough set aside");
            let mem = RefCell::new(mem);
            let copy = |used: &Meter| {
                let mut frames = Metered::<_> {
                    frames: &mut **ram.borrow_mut(),
                    meter: used,
                };
                old.copy_lower_half(&mut **mem.borrow_mut(), &mut frames, &mut |p| p == cached)
                    .ok()
            };
            let done = aside.replace(&mut cell.meter, (need, own), copy, |new, meter| {
                cell.memory = Memory::Mapped(new);
                let old = PageTable::<F>::from_root(old.root());
                let mut frames = Metered::<_> {
                    frames: &mut **ram.borrow_mut(),
                    meter,
                };
                old.destroy_lower_half(&mut **mem.borrow_mut(), &mut frames);
                meter.leave_family();
            });
            assert!(done, "within what it was found to need");
            let shares = needs(self, c).is_some();
            assert!(!shares, "private copies");
            assert!(RESERVE.frames() <= self.ram.free_frames(), "promised twice");
        }
    }

    /// Counts, pots and the reserve against who maps what.
    fn check(&self) {
        let mut pots: BTreeMap<u32, (i64, BTreeSet<u64>, i64)> = BTreeMap::new();
        let mut reserve = 0;
        let mut subtrees: BTreeMap<u32, (BTreeSet<u64>, u64)> = BTreeMap::new();
        let mut in_use = BTreeSet::from([self.kernel.root(), self.cached]);
        for cell in &self.cells {
            let (frames, count, all) = self.mapped(cell);
            in_use.extend(all);
            if matches!(cell.role, Role::Free | Role::Hosted) {
                let kept = cell.role == Role::Free || frames.is_empty();
                assert!(kept, "a template's page that is not the host's");
                continue;
            }
            // Of no family any more, it counts a 2 MiB page's frames alone.
            let count = match &cell.meter.pot {
                Some(_) => count,
                None => frames.len() as u64,
            };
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
            let Some(pot) = &cell.meter.pot else {
                continue;
            };
            let pot = pot.0.load(Ordering::Relaxed);
            let family = pots.entry(cell.family).or_insert((pot, BTreeSet::new(), 0));
            family.1.extend(frames);
            family.2 += count as i64;
        }
        for (family, (pot, frames, counted)) in pots {
            assert_eq!(pot, counted - frames.len() as i64, "the pot of {family}");
            reserve += pot;
        }
        for (root, (frames, limits)) in subtrees {
            assert!(frames.len() as u64 <= limits, "the subtree of {root}");
        }
        for &page in self.ram.wholes.keys() {
            let kept = |p| self.ram.kept.contains(&p);
            let alike = Ram::parts(page).all(|p| kept(p) == kept(page));
            assert!(alike, "a page held whole is kept as one");
        }
        assert_eq!(RESERVE.frames() as i64, reserve, "the reserve");
        assert_eq!(self.ram.refs.len(), in_use.len(), "frames nobody maps");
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

/// A template's 2 MiB page counts for no copy, whole or in pieces: a copy
/// counts the table of its split and the piece it wrote, and nothing comes
/// back to it for the others (design D3).
#[test]
fn a_templates_large_page_counts_for_nobody() {
    let _serial = serial();
    RESERVE.0.store(0, Ordering::Relaxed);
    let mut m = Machine::<Aarch64>::new();
    let large = SMALL.len();
    let mut steps = |ops: &[(usize, Op)]| {
        for (c, op) in ops {
            m.step(*c, op);
            m.check();
        }
        let used = |x: &TestCell<_>| (x.role, x.meter.used());
        let cells: Vec<_> = m.cells.iter().map(used).collect();
        (cells, m.ram.refs.len(), RESERVE.frames())
    };
    let template = (Role::Hosted, 0);
    let (cells, _, promised) = steps(&[(0, Op::Root(1200)), (0, Op::MapLarge(0)), (0, Op::Freeze)]);
    assert_eq!((cells, promised), (vec![template], 0));
    // Two copies: a root, and what a write of one piece takes.
    let (cells, before, _) = steps(&[(0, Op::Fork(8)), (0, Op::Fork(8)), (1, Op::Write(large))]);
    let wrote = (Role::Member, 1 + 2 + 1 + 1); // two tables, the split's, the piece
    assert_eq!(cells, [template, wrote, (Role::Member, 1)]);
    // Without its template, whose whole page the other copy still maps.
    let (cells, after, promised) = steps(&[(0, Op::End)]);
    assert_eq!(cells, [wrote, (Role::Member, 1)]);
    assert_eq!((before - after, promised), (1, 4 + 8), "its root alone");
    // The last whole mapping goes: the piece nobody holds any more is freed.
    let (cells, last, _) = steps(&[(1, Op::End)]);
    assert_eq!(cells, [wrote]);
    assert_eq!(after - last, 1 + 2 + 1, "a root, two tables, a piece");
    let (cells, ..) = steps(&[(0, Op::UnmapLarge(0))]);
    assert_eq!(
        cells,
        [(Role::Member, 4)],
        "of the pieces, the one it wrote"
    );
    steps(&[(0, Op::End)]);
}

/// Cells without a limit share pages that count for nobody once one of them
/// gets a limit, also after another of them ended (design D2).
#[test]
fn a_first_limit_counts_what_no_other_cell_shares() {
    let _serial = serial();
    RESERVE.0.store(0, Ordering::Relaxed);
    let mut m = Machine::<X86_64>::new();
    let ops = [
        (0, Op::Free),
        (0, Op::MapLarge(0)),
        (0, Op::Fork(0)),
        (0, Op::Map(0)), // in tables of its own from here on
        (0, Op::First(10)),
    ];
    for (c, op) in &ops {
        m.step(*c, op);
        m.check();
    }
    // The root, the table it copied, and a page with two tables; the
    // table and the page of 2 MiB it shares are the host's.
    let counted = |m: &Machine<_>| m.cells[0].meter.used();
    let first = counted(&m);
    assert_eq!((first, RESERVE.frames()), (1 + 1 + 3, 10));
    // The other's end gives it nothing, nor its own fork's.
    for (c, op) in &[(1, Op::End), (0, Op::Fork(0)), (1, Op::End)] {
        m.step(*c, op);
        m.check();
        assert_eq!(counted(&m), first);
    }
    m.end(m.cells[0].id);
    m.check();
}

/// A cell that has a table alone again writes in it as it is, the host's
/// since the other's first limit: the page it then maps there is its own,
/// and its own first limit counts it. A walk that left out what is below the
/// host's tables would not.
#[test]
fn a_first_limit_counts_a_page_below_a_table_of_the_hosts() {
    let _serial = serial();
    RESERVE.0.store(0, Ordering::Relaxed);
    let mut m = Machine::<X86_64>::new();
    for (c, op) in &[
        (0, Op::Free),
        (0, Op::Map(0)),
        (0, Op::Fork(0)),
        (1, Op::First(10)),
        (1, Op::End),
        (0, Op::Map(1)), // beside the first, in the same table
        (0, Op::First(10)),
    ] {
        m.step(*c, op);
        m.check();
    }
    assert_eq!(m.cells[0].meter.used(), 1 + 1, "the root and the page");
    m.end(m.cells[0].id);
    m.check();
}

/// The parts of a 2 MiB page are the cell's or the host's together from its
/// first limit on: what is counted is what is given back.
#[test]
fn the_parts_of_a_large_page_count_alike() {
    let _serial = serial();
    let first = SMALL.len(); // the page's first part
    for (change, ends) in [
        (Op::Write(first), true),
        (Op::Write(first), false),
        (Op::UnmapPart(0, 1, 1), true),
        (Op::UnmapPart(0, 1, 1), false),
    ] {
        RESERVE.0.store(0, Ordering::Relaxed);
        let mut m = Machine::<X86_64>::new();
        for (c, op) in [(0, Op::Free), (0, Op::MapLarge(0)), (0, Op::Fork(0))] {
            m.step(c, &op);
        }
        let copy = m.cells[1].id;
        m.step(0, &change);
        m.step(0, &Op::Freeze);
        if ends {
            m.step(0, &Op::End);
        }
        let of = |m: &Machine<_>| m.cells.iter().position(|x| x.id == copy).unwrap();
        for op in [
            Op::First(20),
            Op::UnmapPart(0, 0, 1),
            Op::UnmapPart(0, 1, 1),
            Op::UnmapLarge(0),
        ] {
            let c = of(&m);
            m.step(c, &op);
            m.check();
        }
        while let Some(cell) = m.cells.first() {
            m.end(cell.id);
            m.check();
        }
        assert_eq!(m.ram.recycled_large.len(), 1);
        // The page's next holder counts all of it, and then what is left.
        for op in [Op::Root(1200), Op::MapLarge(0), Op::UnmapPart(0, 1, 40)] {
            m.step(0, &op);
            m.check();
        }
    }
}

/// The machine's memory or frames, as a walk sees them that lets the other
/// cells go on between two entries.
struct Beside<'a, 'm, F: EntryFormat>(&'a RefCell<&'m mut Machine<F>>);

impl<F: EntryFormat> PhysicalMemory for Beside<'_, '_, F> {
    fn read_u64(&self, phys: u64) -> u64 {
        self.0.borrow().mem.read_u64(phys)
    }
    fn write_u64(&mut self, _: u64, _: u64) {
        unreachable!("a count writes nothing")
    }
}

impl<F: EntryFormat> Frames for Beside<'_, '_, F> {
    fn alloc(&mut self) -> Option<u64> {
        unreachable!("a count takes nothing")
    }
    fn alloc_large(&mut self) -> Option<u64> {
        unreachable!("a count takes nothing")
    }
    fn free(&mut self, _: u64, _: PageSize) {
        unreachable!("a count gives nothing back")
    }
    fn share(&mut self, _: u64, _: PageSize) {
        unreachable!("a count shares nothing")
    }
    fn is_shared(&self, phys: u64, size: PageSize) -> bool {
        let ram = &mut self.0.borrow_mut().ram;
        ram.is_shared(phys, size)
    }
    fn is_shared_run(&self, phys: u64, count: u64) -> bool {
        let ram = &mut self.0.borrow_mut().ram;
        ram.is_shared_run(phys, count)
    }
    fn is_kept(&self, phys: u64) -> bool {
        self.0.borrow().ram.kept.contains(&phys)
    }
    fn keep(&mut self, phys: u64, size: PageSize) {
        (&mut self.0.borrow_mut().ram).keep(phys, size);
    }
}

impl<F: EntryFormat> Machine<F> {
    /// The first limit of cell `c`, if it never had one, `room` above what it
    /// counts, while the other cells take the steps of `others`, each after
    /// the walk saw so many more of its entries.
    fn first_beside(&mut self, c: usize, room: u64, others: &[(u32, usize, Op)]) {
        let c = c % self.cells.len().max(1);
        if self.cells.get(c).is_none_or(|x| x.role != Role::Free) {
            return;
        }
        let mut cell = self.cells.remove(c);
        let mut others = others.iter();
        let mut next = others.next();
        let (mut own, mut seen) = (Own::default(), 0);
        let machine = RefCell::new(&mut *self);
        let mut see = |f: &mut Beside<'_, '_, F>, phys, size, shared| {
            own.see(f, phys, size, shared);
            seen += 1;
            while let Some((_, c, op)) = next.filter(|n| seen >= n.0) {
                machine.borrow_mut().step(*c, op);
                (next, seen) = (others.next(), 0);
            }
        };
        match &cell.memory {
            Memory::Mapped(pt) => {
                pt.for_each_held(&Beside(&machine), &mut Beside(&machine), &mut see)
            }
            Memory::Parked(list) => {
                list.for_each_held::<F, _>(&Beside(&machine), &mut Beside(&machine), &mut see)
            }
        }
        // Refused for want of memory, it goes on without a limit.
        if own.large + room <= self.unpromised() {
            cell.meter.start_family(&own);
            cell.meter.set_limit(cell.meter.used() + room);
            self.ids += 1;
            (cell.role, cell.family) = (Role::Member, self.ids);
        }
        // What it counts, no other cell maps.
        let counted = self.mapped(&cell).0;
        for other in self.cells.iter() {
            assert!(
                self.mapped(other).0.is_disjoint(&counted),
                "counted, shared"
            );
        }
        self.cells.insert(c.min(self.cells.len()), cell);
    }
}

/// The frame a 2 MiB page's table may take is set aside with the page, for a
/// family without a limit too: with room for the page alone it is refused.
#[test]
fn a_large_page_needs_room_for_its_table() {
    let _serial = serial();
    for (free, fits) in [(LARGE_FRAMES, false), (LARGE_FRAMES + 1, true)] {
        RESERVE.0.store(0, Ordering::Relaxed);
        let mut ram = Ram {
            neighbour: FRAMES - free,
            ..Ram::default()
        };
        let cell = Meter::family(Quota::NONE.frames());
        let mut cells = Metered::<_> {
            frames: &mut ram,
            meter: &cell,
        };
        assert_eq!(cells.alloc_large().is_some(), fits, "{free} frames free");
        let count = if fits { LARGE_COUNT } else { 0 };
        assert_eq!(cell.used(), count);
        assert_eq!(RESERVE.frames(), u64::from(fits), "its table's");
        assert!(RESERVE.frames() <= ram.free_frames(), "and it is there");
    }
}

/// A cell that fills its limit with 2 MiB pages may leave its domain: its limit
/// need not hold the tables these need only in 4 KiB pages, but memory must
/// before anything is copied. If a copy takes them, it counts them past the
/// limit, one for each 2 MiB page and none more at a further move, the cell gets
/// nothing until it is below, and what is set aside for the next copy is there
/// all the same.
#[test]
fn a_full_cell_may_have_its_own_large_pages() {
    let _serial = serial();
    const HAS: u64 = 3 + LARGE_FRAMES;
    for took in [HAS, HAS + 1] {
        RESERVE.0.store(0, Ordering::Relaxed);
        let mut cell = Meter::new(HAS, HAS);
        assert_eq!(cell.room_for(HAS + 1, 0), None, "past its limit");
        assert_eq!(cell.room_for(HAS + 1, 1), Some(0), "but for the table");
        let mut aside = CopyRoom::default();
        let admit = |free| {
            move |n| {
                RESERVE.add(if n <= free { n as i64 } else { 0 });
                n <= free
            }
        };
        assert!(!aside.up_to(HAS + 1, admit(HAS)), "no room for the table");
        assert_eq!((RESERVE.frames(), cell.used()), (0, HAS), "as it was");
        assert!(aside.up_to(HAS + 1, admit(HAS + 1)));
        let copy = |used: &Meter| {
            used.set_used(took);
            Some(())
        };
        assert!(aside.replace(&mut cell, (HAS + 1, 0), copy, |(), _| {}));
        assert_eq!(cell.used(), took);
        if took > HAS {
            assert_eq!(cell.room_for(took, 0), None, "a further move adds none");
            assert!(!cell.charge(1), "nothing more past its limit");
            let mut ram = Ram::default();
            let mut cells = Metered::<_> {
                frames: &mut ram,
                meter: &cell,
            };
            assert_eq!(cells.alloc(), None);
            cell.set_used(HAS - 1);
            assert!(cell.charge(1), "until it is below");
            cell.credit(1);
            cell.set_used(took);
        }
        // The old pages are free, and the copy's no longer.
        let free = HAS + 1 + HAS - took;
        assert_eq!(RESERVE.frames(), free, "set aside, and there");
        drop(aside);
        assert_eq!(RESERVE.frames(), 0);
    }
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
    let mut cells = Metered::<_> {
        frames: &mut ram,
        meter: &cell,
    };
    let (_root, page) = (cells.alloc().unwrap(), cells.alloc().unwrap());
    let (snapshot, more) = cell.fork().unwrap(); // counts the page
    RESERVE.add(more + snapshot.move_limit(4));
    cells.share(page, PageSize::Small);
    let promised = RESERVE.frames();
    let _copy = cells.alloc_copy(page, PageSize::Small).unwrap();
    let mut theirs = Metered::<_> {
        frames: &mut *cells.frames,
        meter: &snapshot,
    };
    theirs.free(page, PageSize::Small);
    let mut cells = Metered::<_> {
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

    /// Cells without a limit that copy, write and end while one of them is
    /// counted for its first limit, in any place of the walk: each page it
    /// maps is the host's or counted once, by it alone (design D2 of
    /// `count-inherited-memory`).
    #[test]
    fn a_first_limit_beside_copies_that_go_on(
        before in proptest::collection::vec((any::<usize>(), op()), 1..40),
        others in proptest::collection::vec((1..12u32, any::<usize>(), op()), 1..12),
        (c, room) in (any::<usize>(), 0..40u64),
        after in proptest::collection::vec((any::<usize>(), op()), 0..20),
    ) {
        let _serial = serial();
        RESERVE.0.store(0, Ordering::Relaxed);
        let mut m = Machine::<X86_64>::new();
        for (c, op) in [(0, Op::Free), (0, Op::Map(0)), (0, Op::MapLarge(0)), (0, Op::Fork(0))]
            .iter()
            .chain(&before)
        {
            m.step(*c, op);
        }
        m.first_beside(c, room, &others);
        m.check();
        for (c, op) in &after {
            m.step(*c, op);
            m.check();
        }
        while let Some(cell) = m.cells.first() {
            m.end(cell.id);
            m.check();
        }
    }

    /// Cells of any families that leave their domain together, in a memory
    /// that has only what is set aside for them: none takes more than was
    /// found, and all find it (design D6 of `count-inherited-memory`).
    #[test]
    fn what_a_move_sets_aside_is_enough(
        ops in proptest::collection::vec((any::<usize>(), op()), 1..60),
        no_split in proptest::bool::weighted(0.2),
        moves in any::<u32>(),
    ) {
        let _serial = serial();
        RESERVE.0.store(0, Ordering::Relaxed);
        let mut m = Machine::<X86_64>::new();
        m.ram.no_split = no_split;
        m.step(0, &Op::Root(1200));
        m.step(0, &Op::MapLarge(0));
        for (c, op) in &ops {
            m.step(*c, op);
        }
        m.ram.neighbour = 0;
        m.leave_domain(moves);
        m.check();
        while let Some(cell) = m.cells.first() {
            m.end(cell.id);
            m.check();
        }
        assert_eq!(RESERVE.frames(), 0);
    }
}
