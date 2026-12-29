//! Families of forks whose members are suspended and resumed (design D6 of
//! `count-inherited-memory`): the snapshots count what they refer to.

use super::*;
use proptest::prelude::*;
use rhizo_cell::quota::{Metered, RESERVE};
use rhizo_cell::space;
use rhizo_cell::testing::CountingFrames;
use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
use rhizo_mm::paging::X86_64;
use std::cell::RefCell;

const RW: PageFlags = PageFlags::USER
    .union(PageFlags::WRITABLE)
    .union(PageFlags::NO_EXECUTE);

thread_local! {
    /// How often a frame may be shared before its count is full.
    static MOST: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
    static RAM: RefCell<CountingFrames> = RefCell::new(CountingFrames::new(0));
}

/// The frames of the thread, which snapshots give theirs back to as well.
struct Ram;

impl Frames for Ram {
    fn alloc(&mut self) -> Option<u64> {
        RAM.with_borrow_mut(|r| r.alloc())
    }
    fn alloc_large(&mut self) -> Option<u64> {
        RAM.with_borrow_mut(|r| r.alloc_large())
    }
    fn free(&mut self, phys: u64, size: PageSize) {
        RAM.with_borrow_mut(|r| r.free(phys, size));
    }
    fn release(&mut self, phys: u64, size: PageSize, back: impl FnOnce(Option<u64>)) {
        RAM.with_borrow_mut(|r| r.release(phys, size, back));
    }
    fn share(&mut self, phys: u64, size: PageSize) {
        RAM.with_borrow_mut(|r| r.share(phys, size));
    }
    fn is_shared(&self, phys: u64, size: PageSize) -> bool {
        RAM.with_borrow(|r| r.is_shared(phys, size))
    }
    fn is_shared_run(&self, phys: u64, count: u64) -> bool {
        RAM.with_borrow(|r| r.is_shared_run(phys, count))
    }
    fn split(&mut self, phys: u64) -> bool {
        RAM.with_borrow_mut(|r| r.split(phys))
    }
    fn is_kept(&self, phys: u64) -> bool {
        RAM.with_borrow(|r| r.is_kept(phys))
    }
    fn keep(&mut self, phys: u64, _: PageSize) {
        RAM.with_borrow_mut(|r| r.kept.push(phys));
    }
    fn try_share(&mut self, phys: u64, size: PageSize) -> bool {
        let most = MOST.get();
        MOST.set(most.saturating_sub(1));
        if most > 0 {
            self.share(phys, size);
        }
        most > 0
    }
}

/// [`RESERVE`] is of one test at a time.
static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn metered(meter: &Meter) -> Metered<'_, Ram> {
    Metered { frames: Ram, meter }
}

fn release(phys: u64, size: PageSize, meter: Option<&Meter>) {
    metered(meter.expect("a family's")).free(phys, size);
}

/// Three 4 KiB pages, two of them in one table, and a 2 MiB page.
const PAGES: [(u64, u64); 4] = [
    (0x40_0000, FRAME_SIZE),
    (0x40_1000, FRAME_SIZE),
    (0x80_0000_0000, FRAME_SIZE),
    (0x4000_0000, LARGE),
];

struct Live {
    pt: PageTable<X86_64>,
    meter: Meter,
    /// What it was restored from, and the pages still only there.
    from: Option<(Snapshot, Vec<usize>)>,
}

/// A suspended cell's snapshot and the meter that keeps its limit.
struct Waiting(Snapshot, Meter);

/// A snapshot a save reads while its cell goes on, what its pages held, and
/// below which page it still has its frames.
struct Saved(Snapshot, Vec<u64>, usize);

#[derive(Debug, Clone)]
enum Op {
    Fork(u64),
    Write(usize, u64),
    Map(usize),
    Unmap(usize),
    Suspend,
    Resume(bool),
    /// Restores one page more, or drops the snapshot when none is left.
    PageIn(usize),
    /// Unmaps a page not restored yet.
    GiveUp(usize),
    /// A suspended cell gets a snapshot of its own beside the one a save
    /// reads, unless a frame can take no more holders.
    Save(Option<usize>),
    /// A save gives back frames of so many pages.
    LetGo(usize),
    /// A suspended cell is killed.
    Drop,
    /// Snapshots of suspended cells take copies of what others hold.
    Move,
    End,
    NoLarge(bool),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => (0..600u64).prop_map(Op::Fork),
        6 => (0..4usize, 0..20u64).prop_map(|(p, i)| Op::Write(p, i)),
        2 => (0..4usize).prop_map(Op::Map),
        3 => (0..4usize).prop_map(Op::Unmap),
        3 => Just(Op::Suspend),
        3 => any::<bool>().prop_map(Op::Resume),
        4 => any::<usize>().prop_map(Op::PageIn),
        2 => any::<usize>().prop_map(Op::GiveUp),
        2 => proptest::option::weighted(0.2, 0..4usize).prop_map(Op::Save),
        2 => (1..4usize).prop_map(Op::LetGo),
        1 => Just(Op::Drop),
        1 => Just(Op::Move),
        1 => Just(Op::End),
        1 => any::<bool>().prop_map(Op::NoLarge),
    ]
}

#[derive(Default)]
struct Machine {
    mem: FakePhysicalMemory,
    live: Vec<Live>,
    waiting: Vec<Waiting>,
    saved: Vec<Saved>,
    written: u64,
}

impl Machine {
    fn root(meter: Meter) -> Self {
        RAM.set(CountingFrames::new(0x10_0000));
        let mut m = Self::default();
        let pt = PageTable::new(&mut m.mem, &mut || metered(&meter).alloc()).unwrap();
        let from = None;
        m.live.push(Live { pt, meter, from });
        (0..PAGES.len()).for_each(|p| m.step(0, &Op::Map(p)));
        m
    }

    /// Suspends the first cell, of no family, has a save read its snapshot,
    /// and resumes it from its own.
    fn save_lone(&mut self) {
        self.step(0, &Op::Suspend);
        self.step(0, &Op::Save(None));
        self.step(0, &Op::Resume(false));
    }

    fn page_in(&mut self, c: usize, at: usize, restores: bool) {
        let Live { pt, meter, from } = &mut self.live[c];
        let Some((snapshot, pending)) = from else {
            return;
        };
        if !pending.is_empty() {
            let i = pending.swap_remove(at % pending.len());
            let page = snapshot.page(i);
            let there = match page.data {
                Data::Frame(_) => quota::count(page.size),
                Data::Bytes(_) => 0,
            };
            let mem = &mut self.mem;
            if restores {
                let frames = &mut metered(meter);
                let done = meter.restoring(there, || snapshot.restore_page(i, pt, mem, frames));
                done.expect("its limit held them");
            } else {
                snapshot.give_up(i);
                if let Data::Frame(_) = snapshot.page(i).data {
                    let again = snapshot.restore_page(i, pt, mem, &mut metered(meter));
                    assert!(again.is_err(), "its frame may be free");
                }
                meter.expect_less(there, there);
            }
        }
        if pending.is_empty() {
            meter.expect(0, 0);
            *from = None;
        }
    }

    fn finish(&mut self, c: usize) {
        while self.live[c].from.is_some() {
            self.page_in(c, 0, true);
        }
    }

    fn end(&mut self, c: usize) {
        let Live { pt, meter, .. } = self.live.swap_remove(c);
        space::destroy(pt, &mut self.mem, &mut metered(&meter));
    }

    fn step(&mut self, c: usize, op: &Op) {
        let tlb = &mut RecordingTlb::default();
        let c = c % self.live.len().max(1);
        match *op {
            Op::NoLarge(none) => RAM.with_borrow_mut(|r| r.no_large = none),
            Op::Drop => drop(self.waiting.pop()),
            Op::Save(full) => {
                let Some(Waiting(mut whole, aside)) = self.waiting.pop() else {
                    return;
                };
                let set_aside = whole.second_takes(&Ram);
                RESERVE.hold(set_aside);
                MOST.set(full.unwrap_or(usize::MAX));
                let own = whole.second(&mut Ram, set_aside);
                MOST.set(usize::MAX);
                let Some(own) = own else {
                    assert!(full.is_some());
                    RESERVE.release(set_aside);
                    return self.waiting.push(Waiting(whole, aside));
                };
                let rest = |s: &Snapshot| s.bytes[s.sockets_at()..].to_vec();
                assert!(rest(&own) == rest(&whole) && own.tree() == whole.tree());
                assert_eq!(own.signals_bytes(), whole.signals_bytes());
                assert_eq!(own.files_bytes(), []);
                self.waiting.push(Waiting(own, aside));
                let held = self.words(&whole);
                let pages = whole.pages();
                self.saved.push(Saved(whole, held, pages));
            }
            Op::LetGo(most) => {
                if let Some(Saved(whole, _, below)) = self.saved.last_mut() {
                    *below = whole.let_go(*below, most);
                    if *below == 0 {
                        self.saved.pop();
                    }
                }
            }
            Op::Move => {
                if let Some(Waiting(snapshot, _)) = self.waiting.last_mut() {
                    let alone = &mut |phys, size| !Ram.is_shared(phys, size);
                    snapshot.move_to(9, &self.mem, alone);
                }
            }
            Op::Resume(whole) => {
                let Some(Waiting(mut snapshot, aside)) = self.waiting.pop() else {
                    return;
                };
                let pt = PageTable::new(&mut self.mem, &mut || Ram.alloc()).unwrap();
                let mut meter = Meter::new(1, aside.limit());
                drop(aside);
                snapshot.give_back();
                meter.join(snapshot.meter().unwrap());
                let pending = (0..snapshot.pages()).collect();
                let from = Some((snapshot, pending));
                self.live.push(Live { pt, meter, from });
                let c = self.live.len() - 1;
                let Live { meter, from, .. } = &self.live[c];
                let there = from.as_ref().and_then(|f| f.0.meter()).unwrap().used();
                meter.expect(1000, there);
                if whole {
                    self.finish(c);
                }
            }
            _ if self.live.is_empty() => {}
            Op::PageIn(at) => self.page_in(c, at, true),
            Op::GiveUp(at) => self.page_in(c, at, false),
            Op::End => self.end(c),
            Op::Fork(room) if self.live.len() + self.waiting.len() < 5 => {
                self.finish(c);
                let source = &self.live[c];
                let (meter, more) = source.meter.fork().unwrap();
                RESERVE.add(more + meter.move_limit(source.meter.used() + room));
                let frames = &mut metered(&meter);
                let pt = source.pt.fork_lower_half(&mut self.mem, frames).unwrap();
                let from = None;
                self.live.push(Live { pt, meter, from });
            }
            Op::Suspend => {
                self.finish(c);
                let Live { pt, mut meter, .. } = self.live.swap_remove(c);
                let frames = &mut metered(&meter);
                pt.unshare_tables(&mut self.mem, frames).expect("the pot's");
                let cell = Cell::new(5, pt.root(), 0x40_0010, 0x7fff_0000, 0x61_0000);
                let mut snapshot = Snapshot::capture::<X86_64>(
                    Machine_::X86_64,
                    &cell,
                    &[],
                    &WxRanges::default(),
                    &Fs::new(),
                    &[],
                    &Handles::default(),
                    0,
                    &mut self.mem,
                    &mut Ram,
                    release,
                    true,
                    0,
                );
                let pages = snapshot.counts(|_| false);
                match meter.suspend(pages) {
                    Some((counts, mapped)) => {
                        snapshot.count_by(counts);
                        space::destroy(pt, &mut self.mem, &mut metered(&mapped));
                        assert_eq!(mapped.used(), 0);
                    }
                    None => space::destroy(pt, &mut self.mem, &mut metered(&meter)),
                }
                self.waiting.push(Waiting(snapshot, meter));
            }
            Op::Write(p, i) => {
                self.finish(c);
                let Live { pt, meter, .. } = &self.live[c];
                let (at, len) = PAGES[p];
                let at = at + i * FRAME_SIZE % len;
                if pt.translate(&self.mem, at).is_some() {
                    let frames = &mut metered(meter);
                    let done = pt.resolve_write(&mut self.mem, frames, tlb, at);
                    assert_eq!(done, Ok(true), "a copy comes out of the pot");
                    self.written += 1;
                    let phys = pt.translate(&self.mem, at).unwrap().phys;
                    self.mem.write_u64(phys, self.written);
                }
            }
            Op::Map(p) => {
                self.finish(c);
                let Live { pt, meter, .. } = &self.live[c];
                let (at, len) = PAGES[p];
                if pt.translate(&self.mem, at).is_none() {
                    let frames = &mut metered(meter);
                    let _ = space::map_anonymous(pt, &mut self.mem, tlb, frames, at, len, RW);
                }
            }
            Op::Unmap(p) => {
                self.finish(c);
                let Live { pt, meter, .. } = &self.live[c];
                let ((at, len), frames) = (PAGES[p], &mut metered(meter));
                space::unmap(pt, &mut self.mem, tlb, frames, at, len).unwrap();
            }
            _ => {}
        }
    }

    /// A word of each 4 KiB of the pages `of` holds.
    fn words(&self, of: &Snapshot) -> Vec<u64> {
        let word = |i| match of.page(i).data {
            Data::Bytes(b) => (b.chunks(FRAME_SIZE as usize))
                .map(|b| u64_at(b, 0))
                .collect::<Vec<_>>(),
            Data::Frame(phys) => (0..of.page(i).size.bytes() / FRAME_SIZE)
                .map(|f| self.mem.read_u64(phys + f * FRAME_SIZE))
                .collect(),
        };
        (0..of.pages()).flat_map(word).collect()
    }

    /// What a save still reads is what its cell held as it was asked.
    fn check_saved(&self) {
        for Saved(whole, held, below) in &self.saved {
            if *below == whole.pages() {
                assert!(self.words(whole) == *held, "a page of a save changed");
            }
        }
    }

    /// What is set aside is what the limits leave beside what the cells'
    /// snapshots still hold for them, at least what they take anew as they
    /// come back, and one frame less than each frame is
    /// counted.
    fn check(&self) {
        let rest = |m: &Meter, there| {
            let anew = m.counted() - m.used() - there;
            m.limit().saturating_sub(m.used() + there).max(anew) as i64
        };
        let live = self.live.iter().map(|l| &l.meter);
        let there = |l: &Live| l.from.as_ref().map_or(0, |f| f.0.meter().unwrap().used());
        let limits = (self.live.iter().map(|l| rest(&l.meter, there(l))))
            .chain(self.waiting.iter().map(|w| rest(&w.1, 0)));
        let snapshots = (self.live.iter())
            .filter_map(|l| l.from.as_ref().map(|f| &f.0))
            .chain(self.waiting.iter().map(|w| &w.0))
            .chain(self.saved.iter().map(|s| &s.0));
        let counts = live.chain(snapshots.filter_map(|s| s.meter()));
        let counted: u64 = counts.map(Meter::used).sum();
        let pot = counted as i64 - RAM.with_borrow(|r| r.frames()) as i64;
        let aside: i64 = limits.sum();
        assert_eq!(RESERVE.frames() as i64, aside + pot);
        for Waiting(snapshot, record) in &self.waiting {
            let holds = snapshot.meter().unwrap().used();
            // More once the snapshot took copies of its own.
            assert!(holds == record.used() || snapshot.domain() == 9);
        }
    }
}

use rhizo_cell::elf::Machine as Machine_;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn a_suspended_member_counts_what_its_snapshot_holds(
        ops in proptest::collection::vec((any::<usize>(), op()), 1..60),
        lone in any::<bool>(),
    ) {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        // Whatever a failed case left, also below zero.
        RESERVE.add(1 << 20);
        RESERVE.add(-(RESERVE.frames() as i64));
        let mut m = Machine::root(if lone { Meter::new(0, 1200) } else { Meter::family(1200) });
        if lone {
            m.save_lone();
        }
        m.check();
        for (c, op) in &ops {
            m.step(*c, op);
            m.check();
            m.check_saved();
        }
        m.waiting.clear();
        m.saved.clear();
        while !m.live.is_empty() {
            m.end(0);
        }
        prop_assert_eq!((RESERVE.frames(), RAM.with_borrow(|r| r.frames())), (0, 0));
    }
}

/// A page that a cell of no family shares with another one is the host's
/// from its save on: neither snapshot counts it, as when a family starts.
#[test]
fn a_page_shared_before_a_save_counts_for_nobody() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = Machine::root(Meter::new(0, 1200));
    m.step(0, &Op::Suspend);
    let Some(Waiting(mut whole, _)) = m.waiting.pop() else {
        panic!("it is suspended");
    };
    let counted: u64 = PAGES.iter().map(|p| p.1 / FRAME_SIZE).sum::<u64>() + 1;
    let Data::Frame(phys) = whole.page(1).data else {
        panic!("the page is in a frame");
    };
    Ram.share(phys, PageSize::Small);
    let aside = whole.second_takes(&Ram);
    RESERVE.hold(aside);
    let own = whole.second(&mut Ram, aside).expect("it fits");
    assert!(Ram.is_kept(phys));
    for snapshot in [&whole, &own] {
        assert_eq!(snapshot.meter().map(Meter::used), Some(counted - 1));
    }
}
