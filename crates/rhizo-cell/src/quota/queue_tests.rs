//! What is set aside for the queues of cells with a limit (design D1 of
//! `keep-room-for-queues`): counted as they are made, taken as they fill.

use super::tests::serial;
use super::*;
use crate::testing::CountingFrames;
use proptest::prelude::*;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::thread;
use std::vec::Vec;

/// Frames a queue counts for: a socket's.
const QUEUE: u64 = 64;
const QUEUE_BYTES: u64 = QUEUE * FRAME_SIZE;

#[derive(Clone, Debug)]
enum Op {
    /// A new root with this limit, or none.
    Root(Option<u64>),
    /// A child of a cell with a limit, out of what it leaves.
    Child(u64),
    Open,
    /// This many frames more of a queue fill.
    Fill(u64),
    Close,
    /// The cell takes frames for its pages, or gives them back.
    Take(u64),
    Give(u64),
    /// A root's limit becomes this much above its count, or none.
    Limit(Option<u64>),
    /// The cell ends with its queues; a child's limit is its parent's again.
    End,
}

fn ops() -> impl Strategy<Value = Vec<(usize, Op)>> {
    let op = prop_oneof![
        2 => proptest::option::weighted(0.7, 100..900_u64).prop_map(Op::Root),
        1 => (70..300_u64).prop_map(Op::Child),
        5 => Just(Op::Open),
        5 => (1..=QUEUE).prop_map(Op::Fill),
        2 => Just(Op::Close),
        4 => (1..400_u64).prop_map(Op::Take),
        2 => (1..400_u64).prop_map(Op::Give),
        1 => proptest::option::of(0..300_u64).prop_map(Op::Limit),
        1 => Just(Op::End),
    ];
    proptest::collection::vec((0..8_usize, op), 1..120)
}

struct Cell {
    id: usize,
    parent: Option<usize>,
    meter: Meter,
    /// Frames of its pages.
    pages: u64,
    /// How many frames each of its queues took.
    queues: Vec<u64>,
}

impl Cell {
    fn limited(&self) -> bool {
        self.meter.limit() < Quota::NONE.frames()
    }
}

/// Cells, and the frames free beyond the kernel's own reserve.
struct Machine {
    cells: Vec<Cell>,
    free: i64,
    ids: usize,
}

impl Machine {
    /// Whether a cell without a limit, or a new limit, may take `n` frames.
    fn may_take(&self, n: u64) -> bool {
        self.free >= (RESERVE.frames() + n) as i64
    }

    /// Cell `c` takes `n` frames: refused for one with a limit never, and
    /// never the kernel's.
    fn take(&mut self, c: usize, n: u64) -> bool {
        if !self.cells[c].limited() && !self.may_take(n) {
            return false;
        }
        self.free -= n as i64;
        assert!(self.free >= 0, "the kernel's own reserve is taken");
        true
    }

    fn join(&mut self, parent: Option<usize>, meter: Meter) {
        let id = self.ids;
        self.ids += 1;
        self.cells.push(Cell {
            id,
            parent,
            meter,
            pages: 0,
            queues: Vec::new(),
        });
    }

    fn step(&mut self, c: usize, op: &Op) {
        if let Op::Root(limit) = *op {
            if self.cells.len() < 6 && self.may_take(limit.unwrap_or(0)) {
                self.join(None, Meter::new(0, limit.unwrap_or(u64::MAX)));
            }
            return;
        }
        if self.cells.is_empty() {
            return;
        }
        let c = c % self.cells.len();
        let cell = &mut self.cells[c];
        let (id, used, limit) = (cell.id, cell.meter.used(), cell.meter.limit());
        match *op {
            Op::Child(n) if cell.limited() && limit - used >= n => {
                let child = Meter::new(0, u64::MAX);
                RESERVE.add(cell.meter.move_limit(limit - n) + child.move_limit(n));
                self.join(Some(id), child);
            }
            Op::Open => {
                let before = (RESERVE.frames(), RESERVE.promised());
                if cell.meter.charge_queue(QUEUE_BYTES) {
                    cell.queues.push(0);
                } else {
                    let now = (RESERVE.frames(), RESERVE.promised());
                    assert_eq!(now, before, "a refusal keeps nothing");
                }
            }
            Op::Fill(n) => {
                if let Some(q) = cell.queues.iter().position(|q| q + n <= QUEUE)
                    && self.take(c, n)
                {
                    self.cells[c].queues[q] += n;
                }
            }
            Op::Close => {
                if let Some(filled) = cell.queues.pop() {
                    self.free += filled as i64;
                    cell.meter.credit_queue(QUEUE_BYTES);
                }
            }
            Op::Take(n) if used + n <= limit => {
                if cell.limited() {
                    let free = self.free >= RESERVE.promised() as i64;
                    assert!(free, "refused what is set aside for it");
                }
                if self.take(c, n) {
                    self.cells[c].pages += n;
                    self.cells[c].meter.set_used(used + n);
                }
            }
            Op::Give(n) => {
                let n = n.min(cell.pages);
                cell.pages -= n;
                self.free += n as i64;
                cell.meter.set_used(used - n);
            }
            Op::Limit(more) if cell.parent.is_none() => {
                // A new limit has room for what the queues may yet take.
                let queues = cell.meter.queues() / FRAME_SIZE;
                let has = match cell.limited() {
                    true => limit - used + queues,
                    false => 0,
                };
                let needs = more.map_or(0, |n| n + queues);
                let new = more.map_or(u64::MAX, |n| used + n);
                let alone = self.cells.iter().all(|x| x.parent != Some(id));
                if alone && (needs <= has || self.may_take(needs - has)) {
                    self.cells[c].meter.set_limit(new);
                }
            }
            Op::End if self.cells.iter().all(|x| x.parent != Some(id)) => self.end(c),
            _ => {}
        }
    }

    fn end(&mut self, c: usize) {
        let cell = self.cells.remove(c);
        self.free += (cell.pages + cell.queues.iter().sum::<u64>()) as i64;
        if let Some(parent) = self.cells.iter().find(|x| Some(x.id) == cell.parent) {
            give_back(cell.meter.end(), &parent.meter);
        }
    }

    fn check(&self) {
        let limited = || self.cells.iter().filter(|x| x.limited());
        let left: u64 = limited().map(|x| x.meter.limit() - x.meter.used()).sum();
        let queues: u64 = limited().map(|x| x.queues.len() as u64 * QUEUE).sum();
        let filled: u64 = limited().flat_map(|x| &x.queues).sum();
        assert_eq!(RESERVE.promised(), left, "what limits leave");
        assert_eq!(RESERVE.frames(), left + queues, "and their queues");
        assert!(
            self.free >= (left + queues - filled) as i64,
            "{} free, {left} promised and {} for queues to take",
            self.free,
            queues - filled
        );
    }
}

/// The limit of a child that ended, `aside` until now, is `parent`'s again,
/// in one change.
fn give_back(aside: u64, parent: &Meter) {
    RESERVE.add(parent.move_limit(parent.limit() + aside) - aside as i64);
}

proptest! {
    /// However queues, pages, limits and ends come, the frames a limit left
    /// and those its cell's queues may still take are free for it: cells
    /// without a limit do not get them, and the kernel's reserve is whole.
    #[test]
    fn queues_find_the_room_they_count(ops in ops()) {
        let _serial = serial();
        RESERVE.0.store(0, Ordering::Relaxed); // whatever a failed case left
        let mut m = Machine { cells: Vec::new(), free: 2_000, ids: 0 };
        for (c, op) in &ops {
            m.step(*c, op);
            m.check();
        }
        while !m.cells.is_empty() {
            m.end(m.cells.len() - 1); // children come after their parents
            m.check();
        }
        prop_assert_eq!((RESERVE.frames(), RESERVE.promised()), (0, 0));
        prop_assert_eq!(m.free, 2_000);
    }
}

/// A family of two whose cells any CPU runs: the parent, its child while it
/// lives, how many queues each has, and what stays set aside for a child
/// that ended until its parent has it.
struct Family {
    parent: (Meter, u32),
    child: Option<(Meter, u32)>,
    ended: Option<u64>,
}

const PARENT: u64 = 1_000;
const CHILD: u64 = 300;

impl Family {
    fn step(&mut self, n: u64) {
        let open = |cell: &mut (Meter, u32)| {
            cell.1 += u32::from(cell.0.charge_queue(QUEUE_BYTES));
        };
        let close = |cell: &mut (Meter, u32)| {
            if cell.1 > 0 {
                cell.0.credit_queue(QUEUE_BYTES);
                cell.1 -= 1;
            }
        };
        match (n % 6, &mut self.child) {
            (0, _) => open(&mut self.parent),
            (1, _) => close(&mut self.parent),
            (2 | 3, Some(child)) => open(child),
            (4, Some(child)) => close(child),
            (5, Some((child, _))) => {
                self.ended = Some(child.end());
                self.child = None;
            }
            _ if self.ended.is_some() => {
                give_back(self.ended.take().unwrap(), &self.parent.0);
            }
            _ => {
                let (own, child) = (&self.parent.0, Meter::new(0, u64::MAX));
                if own.limit() - own.used() >= CHILD {
                    let more = own.move_limit(own.limit() - CHILD) + child.move_limit(CHILD);
                    RESERVE.add(more);
                    self.child = Some((child, 0));
                }
            }
        }
    }
}

/// Four CPUs open and close queues of the same families, end children that
/// ran on another CPU and give another's limit back, while a fifth looks:
/// what is set aside is the limits at every moment, and no more promised.
#[test]
fn queues_change_the_reserve_at_once_on_every_cpu() {
    const CPUS: u64 = 4;
    let _serial = serial();
    RESERVE.0.store(0, Ordering::Relaxed);
    let families: Vec<_> = (0..CPUS)
        .map(|_| {
            Mutex::new(Family {
                parent: (Meter::new(0, PARENT), 0),
                child: None,
                ended: None,
            })
        })
        .collect();
    let families = Arc::new(families);
    let done = Arc::new(AtomicBool::new(false));
    let look = {
        let done = done.clone();
        thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                let (frames, promised) = (RESERVE.frames(), RESERVE.promised());
                assert_eq!(frames, CPUS * PARENT, "set aside");
                assert!(promised <= CPUS * PARENT, "{promised} promised");
            }
        })
    };
    let cpus: Vec<_> = (0..CPUS)
        .map(|cpu| {
            let families = families.clone();
            thread::spawn(move || {
                let mut n = cpu + 1;
                for _ in 0..50_000 {
                    n = n.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    let r = n >> 33;
                    let family = &families[(r % CPUS) as usize];
                    family.lock().unwrap().step(r / CPUS);
                }
            })
        })
        .collect();
    let ran = cpus.into_iter().all(|c| c.join().is_ok());
    done.store(true, Ordering::Relaxed);
    let looked = look.join().is_ok();
    assert!(ran && looked);
    for family in families.iter() {
        let mut family = family.lock().unwrap();
        if let Some(aside) = family.ended.take() {
            give_back(aside, &family.parent.0);
        }
    }
    drop(families);
    assert_eq!((RESERVE.frames(), RESERVE.promised()), (0, 0));
}

/// A copy gives back pages and files it inherited, which were never counted
/// for it: what it counts for its own queues stays, and no more than its
/// limit is set aside for it.
#[test]
fn what_a_copy_inherited_credits_none_of_its_queues() {
    let _serial = serial();
    RESERVE.0.store(0, Ordering::Relaxed);
    let used = Meter::new(1, 100);
    let mut m = Metered::<_> {
        frames: CountingFrames::new(64),
        meter: &used,
    };
    let inherited = [(); 3].map(|()| m.frames.alloc().expect("a frame"));
    assert!(used.charge(10) && used.charge_queue(QUEUE_BYTES));
    for f in inherited {
        m.free(f, PageSize::Small);
    }
    used.credit(1 << 20);
    assert_eq!(used.used(), QUEUE);
    assert_eq!((RESERVE.frames(), RESERVE.promised()), (100, 100 - QUEUE));
    used.credit_queue(QUEUE_BYTES);
    assert_eq!((used.used(), RESERVE.frames()), (0, 100));
}
