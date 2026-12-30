//! The account of a crew (design D5 of `add-cell-processes`): what its
//! processes count between them, a step of each at a time against a model of
//! the machine's memory, and all at once on several CPUs.

use super::tests::serial;
use super::*;
use crate::testing::CountingFrames;
use proptest::prelude::*;
use std::sync::atomic::AtomicBool;
use std::sync::{Barrier, Mutex};
use std::vec::Vec;

const LARGE: u64 = LARGE_PAGE_SIZE / FRAME_SIZE;
const PAGE: u64 = FRAME_SIZE;

/// Lent to one process's meter after another.
impl Frames for &mut CountingFrames {
    fn over_limit(&mut self) {
        (**self).over_limit();
    }
    fn alloc(&mut self) -> Option<u64> {
        (**self).alloc()
    }
    fn alloc_large(&mut self) -> Option<u64> {
        (**self).alloc_large()
    }
    fn free(&mut self, phys: u64, size: PageSize) {
        (**self).free(phys, size);
    }
    fn share(&mut self, phys: u64, size: PageSize) {
        (**self).share(phys, size);
    }
    fn is_shared(&self, phys: u64, size: PageSize) -> bool {
        (**self).is_shared(phys, size)
    }
    fn is_shared_run(&self, phys: u64, count: u64) -> bool {
        (**self).is_shared_run(phys, count)
    }
}

/// The lead of a crew that uses nothing yet.
fn lead(limit: u64) -> Meter {
    let mut lead = Meter::family(limit);
    assert!(lead.start_crew());
    lead
}

fn account(meter: &Meter) -> &Account {
    meter.account().expect("a crew's")
}

fn promised() -> u64 {
    RESERVE.promised()
}

/// Gives a crew's limit back once nothing of it is left.
fn end(lead: &Meter) {
    assert_eq!(account(lead).frames().0, 0, "all came back");
    let limit = account(lead).frames().1;
    assert_eq!(account(lead).end(), limit);
    assert_eq!((RESERVE.frames(), promised()), (limit, limit));
    RESERVE.release(limit);
}

#[test]
fn a_frame_counts_once_whoever_maps_it() {
    let _serial = serial();
    let lead = lead(6);
    let child = lead.process().unwrap();
    let mut frames = CountingFrames::new(64);
    macro_rules! of {
        ($meter:ident) => {
            Metered::<_> {
                frames: &mut frames,
                meter: &$meter,
            }
        };
    }
    let used = || (account(&lead).frames().0, promised());
    let page = of!(lead).alloc().unwrap();
    assert!(of!(child).try_share(page, PageSize::Small));
    assert_eq!(used(), (1, 5), "a second mapping is not counted");
    // The child writes to it: its copy is one more.
    let copy = of!(child).alloc_copy(page, PageSize::Small).unwrap();
    of!(child).free_copied(page, PageSize::Small);
    assert_eq!(used(), (2, 4));
    // Each could write its own five times over; between them, four frames.
    let more: Vec<_> = (0..4).map(|_| of!(child).alloc().unwrap()).collect();
    assert_eq!(of!(lead).alloc(), None);
    assert!(!lead.charge(1) && !child.charge(1));
    assert_eq!(used(), (6, 0));
    // Each answers for the crew.
    assert_eq!((child.used(), child.limit(), child.is_full()), (6, 6, true));
    // The other's mapping of a page goes, then the last.
    of!(lead).share(copy, PageSize::Small);
    of!(child).free(copy, PageSize::Small);
    assert_eq!(used(), (6, 0));
    of!(lead).free_run(copy, 1);
    of!(lead).free(page, PageSize::Small);
    assert_eq!(used(), (4, 2));
    for page in more {
        of!(child).free(page, PageSize::Small);
    }
    assert_eq!(frames.over_limit, 1);
    drop(child);
    end(&lead);
}

/// A 2 MiB page counts its frames, and the table that splits it one more:
/// one for each process that splits it, whoever gives it back.
#[test]
fn a_large_page_counts_its_frames_and_each_table_that_splits_it() {
    let _serial = serial();
    let lead = lead(LARGE + 4);
    let child = lead.process().unwrap();
    let mut frames = CountingFrames::new(64);
    let mut m = Metered::<_> {
        frames: &mut frames,
        meter: &lead,
    };
    let page = m.alloc_large().unwrap();
    m.share(page, PageSize::Large);
    assert_eq!(account(&child).frames().0, LARGE);
    let tables = [(); 2].map(|()| m.alloc_table(page).unwrap());
    assert_eq!(account(&child).frames().0, LARGE + 2);
    for table in tables {
        m.free_table(page, table);
    }
    m.free(page, PageSize::Large);
    assert_eq!(account(&child).frames().0, LARGE);
    m.free(page, PageSize::Large);
    drop(child);
    end(&lead);
}

/// What a cell counted is its account's as it becomes a lead, and as much
/// stays set aside.
#[test]
fn a_cell_becomes_a_lead_with_what_it_has() {
    let _serial = serial();
    let mut cell = Meter::family(LARGE + 20);
    let mut m = Metered::<_> {
        frames: CountingFrames::new(64),
        meter: &cell,
    };
    let (small, large) = (m.alloc().unwrap(), m.alloc_large().unwrap());
    let mut frames = m.frames;
    assert!(cell.charge(PAGE + 1) && cell.recount(PAGE as i64, PAGE as i64));
    let before = (RESERVE.frames(), promised());
    assert!(cell.start_crew());
    assert!(!cell.start_crew(), "it is one");
    assert_eq!((RESERVE.frames(), promised()), before);
    assert_eq!(account(&cell).frames(), (1 + LARGE + 3, LARGE + 20));
    assert_eq!(account(&cell).bytes(), (2 * PAGE + 1, PAGE));

    // Without a process left it counts for itself again, and becomes one again.
    let process = cell.process().expect("a crew's");
    assert!(!cell.end_crew(1), "a process is left");
    assert!(process.charge(2 * PAGE));
    assert_eq!(process.end(), 0);
    drop(process);
    assert!(cell.end_crew(1) && !cell.end_crew(1));
    assert_eq!((RESERVE.frames(), promised()), (before.0 - 2, before.1 - 2));
    assert_eq!((cell.used(), cell.limit()), (1 + LARGE + 1 + 5, LARGE + 20));
    assert_eq!((cell.heap(), cell.queues()), (4 * PAGE + 1, PAGE));
    assert_eq!(cell.pot().map(|p| p.1), Some(1));
    cell.credit(2 * PAGE);
    assert_eq!((RESERVE.frames(), promised()), before);
    assert!(cell.start_crew());

    // None that a cell outside the crew would count too.
    assert!(cell.fork().is_none() && cell.refer(1).is_none());
    cell.credit(PAGE + 1);
    cell.credit_queue(PAGE);
    let mut m = Metered::<_> {
        frames: &mut frames,
        meter: &cell,
    };
    m.free(small, PageSize::Small);
    m.free(large, PageSize::Large);
    end(&cell);
}

#[test]
fn only_a_cell_alone_in_its_family_with_a_limit_becomes_a_lead() {
    let _serial = serial();
    let mut no_family = Meter::new(0, 9);
    let mut no_limit = Meter::family(Quota::NONE.frames());
    let mut shares = Meter::family(9);
    shares.set_used(1);
    let mut copy = shares.fork().unwrap().0;
    let mut expects = Meter::family(9);
    expects.expect(2, 0);
    for cell in [
        &mut no_family,
        &mut no_limit,
        &mut shares,
        &mut copy,
        &mut expects,
    ] {
        let was = (cell.used(), cell.limit(), cell.held());
        assert!(!cell.start_crew());
        assert!(cell.account().is_none() && cell.process().is_none());
        assert_eq!((cell.used(), cell.limit(), cell.held()), was);
    }
    shares.set_used(0);
}

/// A meter that leaves no room has no account to ask unless it is a crew's.
#[test]
fn a_cap_of_zero_without_a_crew_refuses() {
    let _serial = serial();
    let ended = Meter::family(4);
    RESERVE.release(ended.end());
    let restored = Meter::family(3);
    restored.expect(3, 0);
    for meter in [Meter::new(0, 0), Meter::family(0), ended, restored] {
        let mut m = Metered::<_> {
            frames: CountingFrames::new(64),
            meter: &meter,
        };
        assert_eq!((m.alloc(), m.alloc_large()), (None, None));
        assert_eq!((m.charge(1), m.charge_own(1, 1)), (false, None));
        assert!(!m.recount(1, 1));
        m.credit(1);
        m.recount(-1, -1);
        assert_eq!((meter.used(), meter.heap()), (0, 0));
    }
}

/// The part of what the limit leaves that a call held for itself is not
/// promised twice while it is counted.
#[test]
fn a_part_held_for_a_charge_leaves_with_it() {
    let _serial = serial();
    let lead = lead(8);
    RESERVE.add(Reserve::with_own(3, 3));
    assert_eq!((RESERVE.frames(), promised()), (11, 8));
    assert_eq!(lead.charge_own(2 * PAGE, 3), Some(2));
    assert_eq!((RESERVE.frames(), promised()), (9, 8));
    assert_eq!(lead.charge_own(7 * PAGE, 1), None);
    RESERVE.add(-Reserve::with_own(1, 1));
    // As a single cell's: the caller gives back what it held in parts.
    RESERVE.add(-Reserve::with_own(2, 0));
    assert_eq!((RESERVE.frames(), promised()), (6, 6));
    lead.credit(2 * PAGE);
    end(&lead);
}

/// A step of one process, between any two of which others take theirs.
#[derive(Debug, Clone, Copy)]
enum Step {
    /// Counts frames, and takes them the next time.
    Take(u64),
    /// Gives back the frames it took last.
    Free,
    Charge(u64),
    Credit,
    Queue(u64),
    Unqueue,
    /// The host moves the limit.
    Limit(u64),
    /// Part of the limit goes to a cell below the lead, or comes back.
    Carve(u64),
    Uncarve,
    /// A cell without a limit takes all it may, or gives all back.
    Neighbour(bool),
    /// The process ends, and starts anew.
    End,
}

fn step() -> impl Strategy<Value = Step> {
    let bytes = 1..3 * PAGE;
    prop_oneof![
        4 => (1..6u64).prop_map(Step::Take),
        3 => Just(Step::Free),
        2 => bytes.clone().prop_map(Step::Charge),
        2 => Just(Step::Credit),
        1 => bytes.prop_map(Step::Queue),
        1 => Just(Step::Unqueue),
        1 => (0..40u64).prop_map(Step::Limit),
        1 => (1..8u64).prop_map(Step::Carve),
        1 => Just(Step::Uncarve),
        1 => any::<bool>().prop_map(Step::Neighbour),
        1 => Just(Step::End),
    ]
}

/// What one process has, and the frames it counted but did not take yet.
#[derive(Default)]
struct Has {
    coming: u64,
    frames: Vec<u64>,
    bytes: Vec<u64>,
    queues: Vec<u64>,
}

const MEMORY: u64 = 48;
const PROCESSES: usize = 3;

proptest! {
    #[test]
    fn an_account_holds_what_its_processes_take_step_by_step(
        limit in 1..32u64,
        steps in prop::collection::vec((0..PROCESSES, step()), 1..120),
    ) {
        let _serial = serial();
        let lead = lead(limit);
        let a = account(&lead);
        let mut meters: Vec<_> = (0..PROCESSES).map(|_| lead.process().unwrap()).collect();
        let mut has: [Has; PROCESSES] = Default::default();
        let mut below: Vec<Meter> = Vec::new();
        let (mut taken, mut neighbour) = (0, 0);
        let frames = |bytes: u64| bytes.div_ceil(PAGE);
        let ended = [Step::End; PROCESSES].into_iter().enumerate();
        for (i, step) in steps.into_iter().chain(ended) {
            let (used, limit) = a.frames();
            let heap = a.bytes().0;
            let me = &mut has[i];
            let coming = core::mem::take(&mut me.coming);
            if coming > 0 {
                // Whatever the neighbour took, they are there.
                prop_assert!(MEMORY - taken - neighbour >= coming);
                if matches!(step, Step::End) {
                    a.untake(coming);
                } else {
                    RESERVE.release(coming);
                    taken += coming;
                    me.frames.push(coming);
                }
            }
            let counts = |more: u64| used + more <= limit;
            match step {
                _ if coming > 0 && !matches!(step, Step::End) => {}
                Step::Take(n) => {
                    prop_assert_eq!(a.take(n), counts(n));
                    me.coming = if counts(n) { n } else { 0 };
                }
                Step::Free => if let Some(n) = me.frames.pop() {
                    taken -= n;
                    a.give_back(n);
                },
                Step::Charge(n) => {
                    let ok = counts(frames(heap + n) - frames(heap));
                    prop_assert_eq!(meters[i].charge(n), ok);
                    if ok { me.bytes.push(n) }
                }
                Step::Credit => if let Some(n) = me.bytes.pop() { meters[i].credit(n) },
                Step::Queue(n) => {
                    let ok = counts(frames(heap + n) - frames(heap));
                    prop_assert_eq!(meters[i].charge_queue(n), ok);
                    if ok { me.queues.push(n) }
                }
                Step::Unqueue => if let Some(n) = me.queues.pop() { meters[i].credit_queue(n) },
                Step::Limit(to) => {
                    let free = MEMORY - taken - neighbour - frames(a.bytes().0);
                    if to.saturating_sub(limit) + RESERVE.frames() <= free {
                        prop_assert_eq!(a.set_limit(to), used <= to);
                    }
                }
                Step::Carve(n) => if let Some(less) = limit.checked_sub(n) {
                    let moved = a.move_limit(less);
                    prop_assert_eq!(moved, (used <= less).then_some(-(n as i64)));
                    if let Some(moved) = moved {
                        let child = Meter::new(0, 0);
                        RESERVE.add(moved + child.move_limit(n));
                        below.push(child);
                    }
                },
                Step::Uncarve => if let Some(child) = below.pop() {
                    let back = child.end();
                    let moved = a.move_limit(limit + back).unwrap();
                    RESERVE.add(moved - back as i64);
                },
                Step::Neighbour(true) => {
                    let free = MEMORY - taken - neighbour - frames(a.bytes().0);
                    neighbour += free.saturating_sub(RESERVE.frames());
                }
                Step::Neighbour(false) => neighbour = 0,
                Step::End => {
                    for n in me.frames.drain(..) {
                        taken -= n;
                        a.give_back(n);
                    }
                    me.queues.drain(..).for_each(|n| meters[i].credit_queue(n));
                    me.bytes.drain(..).for_each(|n| meters[i].credit(n));
                    meters[i] = lead.process().unwrap();
                }
            }
            let (used, limit) = a.frames();
            let coming: u64 = has.iter().map(|h| h.coming).sum();
            let (heap, queues) = a.bytes();
            let sum = |of: fn(&Has) -> &Vec<u64>| -> u64 { has.iter().flat_map(of).sum() };
            prop_assert_eq!(queues, sum(|h| &h.queues));
            prop_assert_eq!(heap, queues + sum(|h| &h.bytes));
            prop_assert_eq!(used, taken + coming + frames(heap));
            prop_assert!(used <= limit);
            // Set aside: what the limits leave, what is on its way, and what
            // the queues may yet take. All of it is there.
            let carved: u64 = below.iter().map(Meter::limit).sum();
            prop_assert_eq!(promised(), limit - used + coming + carved);
            prop_assert_eq!(RESERVE.frames(), promised() + frames(queues));
            let in_use = taken + neighbour + frames(heap) - frames(queues);
            prop_assert!(RESERVE.frames() <= MEMORY - in_use);
        }
        below.drain(..).for_each(|child| RESERVE.release(child.end()));
        drop(meters);
        end(&lead);
    }
}

/// Of a process that takes the last frame and one that charges the last page
/// of kernel memory at the same moment, one gets it.
#[test]
fn the_last_frame_goes_to_one_of_two() {
    const ROUNDS: usize = 2_000;
    let _serial = serial();
    let lead = lead(3);
    let a = account(&lead);
    assert!(a.take(2));
    RESERVE.release(2);
    let (start, stop) = (Barrier::new(2), Barrier::new(2));
    let round = |get: &dyn Fn() -> bool, back: &dyn Fn()| {
        let got = |_| {
            start.wait();
            let got = get();
            stop.wait();
            assert_eq!(a.frames(), (3, 3));
            stop.wait();
            if got {
                back();
            }
            got
        };
        (0..ROUNDS).map(got).collect::<Vec<_>>()
    };
    let (took, charged) = std::thread::scope(|s| {
        let other = s.spawn(|| round(&|| a.charge(PAGE), &|| a.credit(PAGE)));
        let take = || a.take(1);
        (round(&take, &|| a.untake(1)), other.join().unwrap())
    });
    assert!(took.iter().zip(&charged).all(|(a, b)| a != b));
    a.give_back(2);
    end(&lead);
}

/// A frame that others hold too (a model's kept block) counts once more for
/// the crew that maps it again, and stays set aside for its other holders; it
/// is refused once another process took the last frame.
#[test]
fn a_frame_of_another_holder_counts_once_more() {
    let _serial = serial();
    let lead = lead(4);
    let other = lead.process().unwrap();
    assert!(other.charge(2 * PAGE));
    let used = || (account(&lead).frames().0, promised());
    assert_eq!(used(), (2, 2));
    assert!(lead.count_again());
    assert_eq!(used(), (3, 2), "one left, and that frame");
    assert_eq!(lead.left(), 1);
    assert!(other.charge(PAGE), "the last one");
    assert!(!lead.count_again());
    assert_eq!(used(), (4, 1), "the limit holds");
    // Its mapping goes, and what was set aside for another holder with it.
    lead.hand_over(1, 0);
    assert_eq!(used(), (3, 2));
    RESERVE.add(-1);
    // One that failed half way, after its unmapping gave none back.
    assert!(lead.count_again());
    assert_eq!(used(), (4, 1));
    lead.hand_over(0, 1);
    RESERVE.add(-1);
    assert_eq!(used(), (3, 1));
    other.credit(3 * PAGE);
    end(&lead);
}

/// What a crew has whatever its limit, some of it for queues, which stay set
/// aside; and the crew's limit goes back with the last of its meters.
#[test]
fn what_a_crew_keeps_past_its_limit_ends_with_its_last_meter() {
    let _serial = serial();
    let lead = lead(3);
    let process = lead.process().unwrap();
    process.bring(PAGE + 1);
    lead.bring_queues(3 * PAGE, 2 * PAGE);
    assert_eq!(account(&lead).frames(), (5, 3));
    assert_eq!((lead.heap(), lead.queues()), (4 * PAGE + 1, 2 * PAGE));
    assert_eq!(RESERVE.frames(), 2, "its queues");
    process.credit_queue(2 * PAGE);
    process.credit(2 * PAGE + 1);
    assert_eq!(lead.end(), 0, "a process is left");
    assert_eq!(account(&process).frames(), (0, 3));
    drop(lead);
    assert_eq!(process.end(), 3);
    assert_eq!((RESERVE.frames(), promised()), (3, 3));
    RESERVE.release(3);
    // Or as it is dropped.
    drop(self::lead(3));
    assert_eq!(RESERVE.frames(), 0);
}

/// What the crew holds already is counted whatever the limit. Past it, what
/// comes back is not set aside until the count is within the limit again.
#[test]
fn past_the_limit_what_comes_back_is_not_set_aside() {
    let _serial = serial();
    let lead = lead(4);
    let a = account(&lead);
    assert!(a.take(3));
    a.bring(3 * PAGE);
    assert_eq!((a.frames(), RESERVE.frames()), ((6, 4), 3), "on their way");
    a.untake(1);
    assert_eq!((a.frames(), RESERVE.frames()), ((5, 4), 2));
    RESERVE.release(2);
    assert!(!a.take(1) && !a.charge(1));
    assert!(!a.set_limit(4), "more is used");
    a.credit(PAGE);
    assert_eq!((a.frames(), RESERVE.frames()), ((4, 4), 0));
    a.give_back(2);
    a.credit(5 * PAGE);
    assert_eq!(a.bytes(), (0, 0), "never more than was counted");
    end(&lead);
}

/// Bytes counted on several CPUs at once: their frames are counted once.
#[test]
fn bytes_charged_at_once_count_their_frames_once() {
    let _serial = serial();
    let lead = lead(64);
    let (a, start) = (account(&lead), Barrier::new(4));
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                start.wait();
                for n in (0..20_000).map(|i| PAGE + i % PAGE) {
                    assert!(a.charge(n), "within the limit");
                    a.credit(n);
                }
            });
        }
    });
    assert_eq!((a.frames().0, RESERVE.frames()), (0, 64));
    end(&lead);
}

/// Memory that several CPUs take from, as the kernel's allocator: what is set
/// aside changes in the step that takes or frees.
struct Memory(Mutex<u64>);

impl Memory {
    /// For a cell without a limit: nothing that is set aside.
    fn take_open(&self) -> bool {
        let mut free = self.0.lock().unwrap();
        let there = *free > promised();
        *free -= u64::from(there);
        there
    }
}

impl Frames for &Memory {
    fn alloc(&mut self) -> Option<u64> {
        unreachable!("a crew takes what is set aside")
    }
    fn alloc_large(&mut self) -> Option<u64> {
        None
    }
    fn alloc_set_aside(&mut self, _: PageSize, aside: &AtomicU64) -> Option<u64> {
        let mut free = self.0.lock().unwrap();
        assert!(*free > 0, "promised, and not there");
        *free -= 1;
        aside.fetch_sub(1, Ordering::Relaxed);
        Some(0)
    }
    fn free(&mut self, _: u64, _: PageSize) {
        unreachable!("told as it is freed")
    }
    fn release(&mut self, _: u64, _: PageSize, back: impl FnOnce(Option<u64>)) {
        let mut free = self.0.lock().unwrap();
        *free += 1;
        back(Some(1));
        assert!(promised() <= *free, "more promised than free");
    }
    fn share(&mut self, _: u64, _: PageSize) {}
    fn is_shared(&self, _: u64, _: PageSize) -> bool {
        false
    }
    fn is_shared_run(&self, _: u64, _: u64) -> bool {
        false
    }
}

/// Three processes that take, give back and end on CPUs of their own, beside
/// a cell without a limit that takes whatever nobody was promised and a host
/// that moves the limit and carves from it: within the limit no frame is
/// missing, and in the end none is left over.
#[test]
fn processes_on_several_cpus_stay_within_one_limit() {
    const ROUNDS: u64 = 4_000;
    const LIMIT: u64 = 24;
    let _serial = serial();
    let lead = lead(LIMIT);
    let memory = Memory(Mutex::new(LIMIT + 8));
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        let processes: Vec<_> = (0..3u64)
            .map(|seed| {
                let (meter, memory) = (lead.process().unwrap(), &memory);
                s.spawn(move || {
                    let (mut has, mut bytes) = (0, Vec::new());
                    let mut random = seed * 77 + 5;
                    for _ in 0..ROUNDS {
                        random = random.wrapping_mul(6_364_136_223_846_793_005) + 1;
                        let mut m = Metered::<_> {
                            frames: memory,
                            meter: &meter,
                        };
                        let n = (random >> 40) % (2 * PAGE);
                        match random >> 61 {
                            0..3 => has += u64::from(m.alloc().is_some()),
                            3..5 if has > 0 => {
                                has -= 1;
                                m.free(0, PageSize::Small);
                            }
                            5 if m.charge(n) => bytes.push(n),
                            _ => bytes.pop().into_iter().for_each(|n| m.credit(n)),
                        }
                        let (used, limit) = account(&meter).frames();
                        assert!(used <= limit, "{used} of {limit}");
                    }
                    let mut m = Metered::<_> {
                        frames: memory,
                        meter: &meter,
                    };
                    (0..has).for_each(|_| m.free(0, PageSize::Small));
                    bytes.into_iter().for_each(|n| m.credit(n));
                })
            })
            .collect();
        s.spawn(|| {
            let mut has = 0;
            while !done.load(Ordering::Relaxed) {
                has += u64::from(memory.take_open());
                if has > 6 {
                    *memory.0.lock().unwrap() += core::mem::take(&mut has);
                }
            }
            *memory.0.lock().unwrap() += has;
        });
        let a = account(&lead);
        s.spawn(|| {
            let mut round = 0;
            while !done.load(Ordering::Relaxed) {
                round += 1;
                let less = LIMIT - round % 9;
                if let Some(moved) = a.move_limit(less) {
                    // To a cell below, and back at its end.
                    let child = Meter::new(0, 0);
                    RESERVE.add(moved + child.move_limit(LIMIT - less));
                    let back = child.end();
                    let moved = a.move_limit(LIMIT).unwrap();
                    RESERVE.add(moved - back as i64);
                }
            }
        });
        let results: Vec<_> = processes.into_iter().map(|p| p.join()).collect();
        done.store(true, Ordering::Relaxed);
        results.into_iter().for_each(|r| r.unwrap());
    });
    assert_eq!(*memory.0.lock().unwrap(), LIMIT + 8);
    end(&lead);
}

/// A crew past its limit, which it was brought to, keeps the limit it has as
/// the tree gives it again; a lower one is refused and changes nothing.
#[test]
fn a_crew_past_its_limit_keeps_it() {
    let _serial = serial();
    let lead = lead(3);
    assert!(lead.charge(3 * PAGE));
    lead.bring(PAGE);
    let before = (account(&lead).frames(), RESERVE.frames());
    assert_eq!(before.0, (4, 3));
    assert_eq!(lead.move_limit(3), 0);
    assert_eq!(account(&lead).move_limit(2), None);
    assert_eq!((account(&lead).frames(), RESERVE.frames()), before);
    lead.credit(4 * PAGE);
    end(&lead);
}

/// What a program is loaded with is lent out of the limit, no more than it
/// leaves, by a crew as by a cell alone. It stays set aside, and a crew's
/// limit goes back up also where more is used than that.
#[test]
fn what_is_lent_leaves_the_limit_and_stays_set_aside() {
    let _serial = serial();
    let alone = Meter::new(0, 9);
    let lead = lead(9);
    for meter in [&alone, &lead] {
        let before = RESERVE.frames();
        assert!(meter.charge(3 * PAGE));
        assert_eq!(meter.lend(4), 4);
        assert_eq!((meter.limit(), meter.left()), (5, 2));
        assert_eq!(meter.lend(4), 2, "all that is left");
        assert_eq!(meter.lend(4), 0);
        assert_eq!(RESERVE.frames(), before - 3, "set aside for the borrower");
        assert!(!meter.charge(1));
        meter.bring(2 * PAGE);
        assert_eq!(meter.move_limit(9), 4, "used is 5");
        assert_eq!(RESERVE.frames(), before - 3, "the borrower's comes back");
        RESERVE.add(4 - 6); // what it had been lent goes with it
        meter.credit(5 * PAGE);
        assert_eq!(RESERVE.frames(), before);
    }
    RESERVE.release(alone.end());
    end(&lead);
}
