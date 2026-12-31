//! How cells share the CPUs (design D23 of `add-cell-hierarchy`): domains
//! by their roots' weights, then the cells of a domain by their weights
//! flattened along the tree, both by virtual time; and CPU caps per
//! subtree, over periods of [`PERIOD_NS`].
//!
//! Domains, cells and capped nodes are plain identifiers: the tree is the
//! caller's, which tells what changed in it ([`Fair::tell`]): the shares are
//! computed then, never when a cell runs.

mod tree;

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::ops::{Index, IndexMut, Range};
use tree::{Entry, FEW, Tree};

mod links;

#[cfg(test)]
use links::UNIT;
pub use links::{Forest, Node, Told};

/// A node's CPU weight when it sets none.
pub const DEFAULT_WEIGHT: u32 = 100;

/// The period over which a CPU cap is counted: a cap of 1.5 CPUs is
/// 150 ms of CPU time per period, for the whole subtree.
pub const PERIOD_NS: u64 = 100_000_000;

/// A share for tests that place no tree.
#[cfg(test)]
pub const WHOLE: u64 = 1 << 32;

/// The most cells from a cell up to its domain's root.
pub const DEPTH: usize = 16;

/// An empty vector with room for `n`; `None` without memory.
pub fn with_room<T>(n: usize) -> Option<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).ok()?;
    Some(v)
}

/// Room for entries to come, first measured, then taken, by the same walk
/// over the tables ([`Fair::room`], `Scheduler::room`): once taken,
/// queueing those entries allocates nothing.
#[derive(Debug, Default)]
pub struct Room {
    /// Whether to take it, not only to measure it.
    pub take: bool,
    /// The bytes the tables that must grow will have.
    pub bytes: usize,
    /// Whether the memory ran out as it was taken.
    pub short: bool,
}

impl Room {
    /// A table of `T` with room for `cap` is to hold `n`: whether it grows
    /// now, and by how much. Doubles, so that entries joining one at a time
    /// do not each copy the table.
    fn grows<T>(&mut self, (len, cap): (usize, usize), n: usize) -> Option<usize> {
        if n <= cap {
            return None;
        }
        let n = n.max(2 * cap);
        self.bytes += n * size_of::<T>();
        (self.take && !self.short).then_some(n - len)
    }

    /// `v` is to hold `n`.
    pub fn vec<T>(&mut self, v: &mut Vec<T>, n: usize) {
        if let Some(more) = self.grows::<T>((v.len(), v.capacity()), n) {
            self.short |= v.try_reserve_exact(more).is_err();
        }
    }

    pub(crate) fn deque<T>(&mut self, v: &mut VecDeque<T>, n: usize) {
        if let Some(more) = self.grows::<T>((v.len(), v.capacity()), n) {
            self.short |= v.try_reserve_exact(more).is_err();
        }
    }

    /// `lanes` are to be one for each of `cpus`, holding `n` cells each.
    fn lanes(&mut self, lanes: &mut Vec<Lane>, cpus: usize, n: usize) {
        self.vec(lanes, cpus);
        for cpu in 0..cpus {
            if self.take && !self.short && cpu == lanes.len() {
                lanes.push(Lane::default());
            }
            match lanes.get_mut(cpu) {
                Some(lane) => self.vec(&mut lane.heap, n),
                None => self.vec(&mut Vec::<Slot>::new(), n),
            }
        }
    }
}

/// The most of a slice that counts as one: a cell gives its CPU up at the
/// second tick. Time past that counts in full and is not a slice, as work of
/// the kernel is not ([`Share::charge_work`]).
const TWO_TICKS_NS: u64 = 2 * crate::SLICE_NS;

/// The longest slice, `ns`, as the domains count it: rounded up to four
/// significant bits after the first.
fn rounded(ns: u64) -> u64 {
    ns.next_multiple_of((1 << ns.ilog2()) / 16 + u64::from(ns < 16))
}

/// Entries by identifier, each at a place of its own that stays the same
/// while others come and go: what else knows an entry knows its place.
#[derive(Debug, Clone)]
struct Table<T> {
    /// Identifiers and places, by identifier.
    ids: Vec<(u32, u32)>,
    places: Vec<T>,
    /// Places without an entry.
    free: Vec<u32>,
}

impl<T> Table<T> {
    const NEW: Self = Self {
        ids: Vec::new(),
        places: Vec::new(),
        free: Vec::new(),
    };

    fn room(&mut self, room: &mut Room, n: usize) {
        room.vec(&mut self.ids, n);
        room.vec(&mut self.places, n);
        room.vec(&mut self.free, n);
    }

    #[inline]
    fn at(&self, id: u32) -> Option<usize> {
        let at = self.ids.binary_search_by_key(&id, |e| e.0).ok()?;
        Some(self.ids[at].1 as usize)
    }

    /// Adds an entry known by `id`, not there yet; returns its place.
    fn add(&mut self, id: u32, entry: T) -> usize {
        let place = match self.free.pop() {
            Some(place) => {
                self.places[place as usize] = entry;
                place
            }
            None => {
                self.places.push(entry);
                self.places.len() as u32 - 1
            }
        };
        let at = self.ids.partition_point(|e| e.0 < id);
        self.ids.insert(at, (id, place));
        place as usize
    }

    /// The entry known by `id` is not known any more: returns its place,
    /// which is not free yet.
    fn remove(&mut self, id: u32) -> Option<usize> {
        let at = self.ids.binary_search_by_key(&id, |e| e.0).ok()?;
        Some(self.ids.remove(at).1 as usize)
    }

    /// The entry known by `old` is known by `new`, which none is.
    fn rekey(&mut self, old: u32, new: u32) -> Option<usize> {
        let place = self.remove(old)?;
        let at = self.ids.partition_point(|e| e.0 < new);
        self.ids.insert(at, (new, place as u32));
        Some(place)
    }

    #[cfg(test)]
    fn iter(&self) -> impl Iterator<Item = &T> {
        self.ids.iter().map(|e| &self.places[e.1 as usize])
    }
}

impl<T> Index<usize> for Table<T> {
    type Output = T;

    #[inline(always)]
    fn index(&self, place: usize) -> &T {
        &self.places[place]
    }
}

impl<T> IndexMut<usize> for Table<T> {
    #[inline(always)]
    fn index_mut(&mut self, place: usize) -> &mut T {
        &mut self.places[place]
    }
}

/// A cell's CPU time used, divided by its share of its domain.
#[derive(Debug, Clone, Copy)]
struct Account {
    share: u64,
    /// `2^64 / weight`: a charge multiplies, never divides.
    inv: u64,
    vtime: u128,
    /// How far behind its domain's clock it was when it last left the
    /// queue, a slice at most: what it waited for and did not get.
    owed: u128,
    /// What a full slice adds to [`vtime`](Self::vtime).
    slice: u128,
}

impl Account {
    fn new(weight: u64) -> Self {
        let weight = weight.max(1);
        let inv = reciprocal(weight);
        Self {
            share: weight,
            inv,
            vtime: 0,
            owed: 0,
            slice: scaled(crate::SLICE_NS, inv),
        }
    }

    /// Sets its share: the CPU time it is ahead of `clock` by, or behind,
    /// stays the same.
    fn reweigh(&mut self, share: u64, clock: u128) {
        let share = share.max(1);
        if share != self.share {
            let scale = |v: u128| v * u128::from(self.share) / u128::from(share);
            let off = scale(self.vtime.abs_diff(clock));
            let vtime = match self.vtime < clock {
                true => clock.saturating_sub(off),
                false => clock + off,
            };
            *self = Self {
                vtime,
                owed: scale(self.owed),
                ..Self::new(share)
            };
        }
    }

    /// It leaves the queue, or its slice, as its domain's clock reads `clock`.
    #[inline]
    fn leave(&mut self, clock: u128) {
        self.owed = clock.saturating_sub(self.vtime).min(self.slice);
        self.vtime = self.vtime.max(clock - self.owed);
    }

    /// Its virtual time at the end of a full slice from now.
    fn finish(&self) -> u128 {
        self.vtime + self.slice
    }
}

/// A weight of 1 as parted among the CPUs ([`part`]).
const PARTS: u64 = 1 << 16;

/// Of `weight`, the part that `share` is of `sum`: at least one, and those
/// of up to `parts` parts add up to no more than the weight.
#[inline]
fn part(weight: u64, share: u64, sum: u64, parts: usize) -> u64 {
    if share == sum {
        return weight;
    }
    let weight = weight - parts as u64;
    1 + match weight.checked_mul(share) {
        Some(all) => all / sum,
        None => (u128::from(weight) * u128::from(share) / u128::from(sum)) as u64,
    }
}

/// A domain's CPU time used on one CPU, divided by the part of its weight
/// there, in units of 2^-12 ns per unit of weight: 64 bits, compared by
/// their wrapping difference ([`before`]), as the virtual times compared
/// stay within 2^63 units of each other.
#[derive(Debug, Clone, Copy)]
struct Paced {
    /// In [`PARTS`].
    weight: u64,
    inv: u64,
    vtime: u64,
    /// What the longest slice charged so far ([`Fair::longest`]) adds to
    /// [`vtime`](Self::vtime).
    slice: u64,
}

impl Paced {
    fn new(weight: u64, longest: u64) -> Self {
        let weight = weight.max(1);
        let inv = reciprocal(weight);
        Self {
            weight,
            inv,
            vtime: 0,
            slice: paced(longest, inv),
        }
    }

    /// Sets its weight: the CPU time it is ahead of `clock` by, or behind,
    /// stays the same.
    fn reweigh(&mut self, weight: u64, clock: u64, longest: u64) {
        let new = Self::new(weight, longest);
        let vtime = if before(self.vtime, clock) {
            let off = self.time(clock.wrapping_sub(self.vtime));
            clock.wrapping_sub(paced(off, new.inv))
        } else {
            let off = self.time(self.vtime.wrapping_sub(clock));
            clock.wrapping_add(paced(off, new.inv))
        };
        *self = Self { vtime, ..new };
    }

    /// The CPU time, in ns, that takes its virtual time `off` further.
    fn time(&self, off: u64) -> u64 {
        ((u128::from(off) * u128::from(self.weight)) >> 28) as u64
    }

    /// Its virtual time, and once it ran a slice more.
    fn times(&self) -> (u64, u64) {
        (self.vtime, self.vtime.wrapping_add(self.slice))
    }

    fn charge(&mut self, ns: u64) {
        self.vtime = self.vtime.wrapping_add(paced(ns, self.inv));
    }

    /// The CPU time it is owed as its CPU's clock reads `clock`, or owes
    /// (less than nothing), in ns.
    fn balance(&self, clock: u64) -> i64 {
        match before(self.vtime, clock) {
            true => self.time(clock.wrapping_sub(self.vtime)) as i64,
            false => -(self.time(self.vtime.wrapping_sub(clock)) as i64),
        }
    }

    /// Sets its [`balance`](Self::balance).
    fn set_balance(&mut self, ns: i64, clock: u64) {
        let off = paced(ns.unsigned_abs(), self.inv);
        self.vtime = match ns < 0 {
            true => clock.wrapping_add(off),
            false => clock.wrapping_sub(off),
        };
    }
}

/// `ns * 2^28 / weight`, `weight` in [`PARTS`], from its [`reciprocal`]
/// `inv`.
#[inline]
fn paced(ns: u64, inv: u64) -> u64 {
    ((u128::from(ns) * u128::from(inv)) >> 36) as u64
}

/// Whether virtual time `a` comes before `b`.
#[inline]
fn before(a: u64, b: u64) -> bool {
    (a.wrapping_sub(b) as i64) < 0
}

/// The later of virtual times `a` and `b`.
#[inline]
fn later(a: u64, b: u64) -> u64 {
    if before(a, b) { b } else { a }
}

/// `2^64 / weight`, or one less.
fn reciprocal(weight: u64) -> u64 {
    u64::MAX / weight.max(1)
}

/// `ns * 2^48 / weight` from `inv`, the weight's [`reciprocal`]: one
/// multiplication (within one unit of the quotient).
#[inline]
fn scaled(ns: u64, inv: u64) -> u128 {
    (u128::from(ns) * u128::from(inv)) >> 16
}

/// [`scaled`] for a time that may be less than nothing.
fn virt(ns: i64, weight: u64) -> i128 {
    i128::from(ns.signum()) * scaled(ns.unsigned_abs(), reciprocal(weight)) as i128
}

/// The time, in ns, that takes the virtual time of `weight` `off` further.
fn time(off: i128, weight: u64) -> i64 {
    ((off * i128::from(weight)) >> 48) as i64
}

/// No CPU: see [`Member::home`].
const NOWHERE: u32 = u32::MAX;

/// A cell the scheduler shares by weight.
#[derive(Debug, Clone)]
struct Member {
    key: u32,
    /// Its domain's place in [`Fair::domains`].
    dom: u32,
    /// The CPU whose [`Lane::clock`] its virtual time goes by, where it was
    /// last queued; [`NOWHERE`] before it is queued in its domain.
    home: u32,
    /// The CPU it counts on: where it is queued, or was as it was taken to
    /// run; [`NOWHERE`] while it is neither queued nor runs.
    on: u32,
    /// The CPU that took it and has not given it back, or [`NOWHERE`].
    runs: u32,
    account: Account,
    capped: Vec<u32>,
    /// Its parent's place in [`Fair::cells`], or [`NOWHERE`] for a root.
    up: u32,
    weight: u32,
    /// The sum of its children's weights.
    below: u32,
    /// Whether it has a cap.
    limited: bool,
}

impl Member {
    fn is_queued(&self) -> bool {
        self.on != NOWHERE && self.runs == NOWHERE
    }
}

/// A queued cell of one domain on one CPU, by the virtual time it would
/// end a full slice with, then arrival.
#[derive(Debug, Clone, Copy)]
struct Slot {
    finish: u128,
    arrival: u64,
    key: u32,
    /// Its cell's place in [`Fair::cells`].
    cell: u32,
}

impl Slot {
    fn before(&self, other: &Self) -> bool {
        (self.finish, self.arrival) < (other.finish, other.arrival)
    }
}

/// The queued cells of one domain on one CPU: a binary heap, least
/// [`Slot::finish`] first.
#[derive(Debug, Clone)]
struct Lane {
    heap: Vec<Slot>,
    /// Where its domain is in its CPU's [`Clock::present`], or [`NOWHERE`]:
    /// there from its first queued cell until a pick finds it empty, so that
    /// a domain whose cell runs and comes back does not leave and join each
    /// time.
    listed: u32,
    /// The part of its domain's weight here and its virtual time, by this
    /// CPU's clock. The part stays as it was while no cell counts here.
    account: Paced,
    /// The shares of its cells that count here ([`Member::on`]).
    count: u64,
    /// What it adds to [`Clock::load`]: its part, or nothing.
    load: u64,
    /// What its domain was owed here, in ns of CPU time, when none of its
    /// cells counted here any more ([`Dom::leave`]).
    owed: u64,
    /// The virtual time of a cell of its domain that always had work here:
    /// where one that comes starts.
    clock: u128,
    /// The shares of its queued cells; not kept while there are none.
    queued: u64,
    /// The shares [`clock`](Self::clock) last went by and their
    /// [`reciprocal`].
    rate: (u64, u64),
}

impl Default for Lane {
    fn default() -> Self {
        Self {
            heap: Vec::new(),
            listed: NOWHERE,
            account: Paced::new(PARTS, 0),
            count: 0,
            load: 0,
            owed: 0,
            // Far enough on that it never goes back to 0.
            clock: 1 << 96,
            queued: 0,
            rate: (0, 0),
        }
    }
}

impl Lane {
    /// The virtual time of a cell here that is owed nothing, with the `all`
    /// that its domain is owed (ns, or less than nothing) parted among them.
    fn even(&self, all: i64) -> u128 {
        self.clock.wrapping_add(virt(all, self.count) as u128)
    }

    /// Its domain is owed `all` here, and `count` is the shares of the cells
    /// that count: its clock changes so that each is owed what it was.
    fn settle(&mut self, all: i64, count: u64, now: u64) {
        let even = self.even(self.account.balance(now));
        self.account.set_balance(all, now);
        if count != 0 {
            self.clock = even.wrapping_sub(virt(all, count) as u128);
        }
    }

    /// Its clock goes on: a cell ran for `ns`, and the shares of those with
    /// work, its own among them, are `busy`.
    #[inline]
    fn pass(&mut self, ns: u64, busy: u64) {
        if busy != self.rate.0 {
            self.rate = (busy, reciprocal(busy));
        }
        self.clock += scaled(ns, self.rate.1);
    }

    #[inline]
    fn push(&mut self, slot: Slot) {
        self.heap.push(slot);
        self.up(self.heap.len() - 1);
    }

    /// Removes the slot at `i`.
    #[inline]
    fn remove(&mut self, i: usize) -> Slot {
        if self.heap.len() == 1 {
            return self.heap.pop().expect("one slot");
        }
        let slot = self.heap.swap_remove(i);
        if i < self.heap.len() {
            self.down(i);
            self.up(i);
        }
        slot
    }

    /// Orders the slots again, all changed.
    fn order(&mut self) {
        for i in (0..self.heap.len() / 2).rev() {
            self.down(i);
        }
    }

    fn up(&mut self, mut i: usize) {
        while i > 0 {
            let parent = (i - 1) / 2;
            if !self.heap[i].before(&self.heap[parent]) {
                break;
            }
            self.heap.swap(i, parent);
            i = parent;
        }
    }

    fn down(&mut self, mut i: usize) {
        loop {
            let (l, r) = (2 * i + 1, 2 * i + 2);
            let mut least = i;
            if l < self.heap.len() && self.heap[l].before(&self.heap[least]) {
                least = l;
            }
            if r < self.heap.len() && self.heap[r].before(&self.heap[least]) {
                least = r;
            }
            if least == i {
                return;
            }
            self.heap.swap(i, least);
            i = least;
        }
    }
}

/// A domain: its weight, and its queued cells on each CPU.
#[derive(Debug, Clone)]
struct Dom {
    id: u32,
    /// In [`PARTS`].
    weight: u64,
    /// The shares of its cells that count, on any CPU.
    busy: u64,
    /// The CPUs it has a part on, or a cell that counts: one bit each.
    on: u64,
    lanes: Vec<Lane>,
    /// The CPU whose queue a cell of it was last taken from.
    home: u32,
    /// How many cells it has.
    cells: u32,
    /// Whether it is in [`Fair::changed`].
    changed: bool,
    /// Whether queued cells of it left or have other shares: those queued
    /// are not in order.
    mixed: bool,
    /// The CPU time charged to it, exactly (in-kernel tests).
    #[cfg(any(test, feature = "ktest"))]
    charged: u64,
}

impl Dom {
    fn new(id: u32, lanes: Vec<Lane>) -> Self {
        Self {
            id,
            weight: u64::from(DEFAULT_WEIGHT) * PARTS,
            busy: 0,
            on: 0,
            lanes,
            home: 0,
            cells: 0,
            changed: false,
            mixed: false,
            #[cfg(any(test, feature = "ktest"))]
            charged: 0,
        }
    }

    /// A cell of `share` counts on CPU `on` too.
    fn add(&mut self, on: u32, share: u64) {
        self.busy += share;
        self.on |= 1 << on;
        self.lanes[on as usize].count += share;
    }

    /// Its last cell leaves CPU `q`, whose clock reads `clock`: what it was
    /// owed there, a slice at most.
    fn leave(&mut self, q: usize, clock: u64) {
        let Lane { account, owed, .. } = &mut self.lanes[q];
        let behind = match before(account.vtime, clock) {
            true => clock.wrapping_sub(account.vtime),
            false => 0,
        };
        *owed = account.time(behind.min(account.slice));
    }

    /// It comes to CPU `q`, none of its cells there: as far ahead of the
    /// clock, in CPU time, or behind it, as it was when it left. If it left
    /// the CPU it last ran on too, that comes along. None is ahead by more
    /// than a slice on each CPU and two more: a longer lead is a clock that
    /// went round while it slept.
    fn come(&mut self, q: usize, clocks: &[Clock]) {
        let lead = |lane: &Lane, q: usize| {
            let lead = lane.account.vtime.wrapping_sub(clocks[q].vtime);
            let lead = if before(lead, 0) { 0 } else { lead };
            let most = lane.account.slice;
            let most = most.saturating_mul(clocks.len() as u64 + 2);
            lane.account.time(lead.min(most))
        };
        let home = self.home as usize;
        let (mut ahead, mut owed) = (lead(&self.lanes[q], q), self.lanes[q].owed);
        if home != q && self.lanes[home].count == 0 {
            let left = &mut self.lanes[home];
            ahead = ahead.max(lead(left, home));
            owed = core::mem::take(&mut left.owed);
            left.account.vtime = clocks[home].vtime;
        }
        let Lane { account, .. } = &mut self.lanes[q];
        account.vtime = match ahead {
            0 => clocks[q].vtime.wrapping_sub(paced(owed, account.inv)),
            _ => clocks[q].vtime.wrapping_add(paced(ahead, account.inv)),
        };
    }
}

/// A capped node: its budget per period, what it used and has not paid yet,
/// as of `period` (design D1 of `owe-cap-overrun`).
#[derive(Debug, Clone, Copy)]
struct Cap {
    node: u32,
    budget: u64,
    period: u64,
    used: u64,
    /// While it owes a budget or more: when it owes less again.
    until: Option<u64>,
}

impl Cap {
    /// Pays a budget for each period begun since the last one paid for.
    fn pay(&mut self, period: u64) {
        let begun = period.saturating_sub(self.period);
        if begun > 0 {
            self.used = self.used.saturating_sub(self.budget.saturating_mul(begun));
            self.period = period;
        }
    }

    /// Its budget is `budget` from `period` on: what it owes until then is
    /// paid by the old one. Returns the end of its stop so far if that now
    /// ends sooner.
    fn set_budget(&mut self, budget: u64, period: u64) -> Option<u64> {
        self.pay(period);
        self.budget = budget;
        // One not stopped stays so until its next charge.
        let until = self.until?;
        self.stop();
        self.until.is_none_or(|u| u < until).then_some(until)
    }

    /// Stops it for as long as it owes a budget or more.
    fn stop(&mut self) {
        let periods = self.used / self.budget.max(1);
        self.until = (periods > 0).then(|| (self.period + periods).saturating_mul(PERIOD_NS));
    }
}

/// Notes in `sooner` that a stop until `until` ends sooner, once.
fn ends_sooner(sooner: &mut Vec<u64>, until: u64) {
    if !sooner.contains(&until) {
        sooner.push(until);
    }
}

/// One CPU's queue as the scheduler shares it by weight, and the virtual
/// time of the CPU: how far a domain that always had work on it would
/// have gone.
#[derive(Debug, Clone, Default)]
struct Clock {
    vtime: u64,
    /// Of [`vtime`](Self::vtime), what is not CPU time that was given: see
    /// [`pace`](Self::pace).
    jumped: u64,
    /// What its cell's clock had [`jumped`](Self::jumped) as this CPU took it.
    seen: u64,
    /// What [`pace`](Self::pace) is ahead of the time given.
    ahead: u64,
    /// The CPU time it gave since [`LOOK_NS`] of it last went by: then, until
    /// it runs again, all that go to its queue look for a better CPU
    /// ([`Fair::goes`]).
    ran: u64,
    /// The cell that came last for being behind: another goes next.
    came: Option<u32>,
    /// Where in [`present`](Self::present) the next look at those that wait
    /// begins.
    next: usize,
    /// The parts of the domains' weights here, and their [`reciprocal`],
    /// 0 for none: a cell that runs then, as its domain left, takes the clock
    /// nowhere.
    load: u64,
    inv: u64,
    /// The domains with queued cells here (places in [`Fair::domains`]),
    /// and some whose lane here has emptied since (see [`Lane::listed`]).
    present: Vec<u32>,
    /// Queued entries no cell is known for, by arrival: run first.
    strays: Vec<(u64, u32)>,
    /// The place in [`Fair::cells`] of the cell last picked for this CPU:
    /// what its charge and requeue look up.
    last: Option<u32>,
}

impl Clock {
    /// The CPU time given here over the load at that time, in the units of
    /// [`vtime`](Self::vtime).
    fn pace(&self) -> u64 {
        let given = self.vtime.wrapping_sub(self.jumped);
        given.wrapping_add(self.ahead)
    }

    fn set_pace(&mut self, pace: u64) {
        self.ahead = pace.wrapping_sub(self.vtime.wrapping_sub(self.jumped));
    }

    fn set_load(&mut self, load: u64) {
        self.load = load;
        self.inv = if load == 0 { 0 } else { reciprocal(load) };
    }
}

/// What a CPU sees of those a cell may run on, as it looks for a better one.
struct View {
    /// The least loaded, and its load: the CPU itself among equals.
    light: usize,
    low: u64,
    /// The one whose load got the most time for its weight, and how many
    /// slices the CPU that looks is behind it.
    far: usize,
    lag: u64,
    /// The load of all of them, and how many they are.
    sum: u64,
    cpus: u64,
}

/// How the entries of a [`Scheduler`](crate::Scheduler) share the CPUs.
/// `()` is round robin, at no cost: every hook does nothing and is
/// compiled away. `Option<Fair>` chooses at run time: round robin while
/// `None`, at the cost of a test in each locked section.
///
/// While entries share by weight, the scheduler tells the share every
/// entry it queues ([`queued`](Self::queued)) and every one it takes out
/// other than by [`pick`](Self::pick) ([`dequeued`](Self::dequeued)), so
/// that a pick needs no search of the queue.
pub trait Share {
    /// No weight, nothing used, for `cpus` CPUs.
    fn new(cpus: usize) -> Self;

    /// Whether a CPU picks among its queue by weight rather than taking the
    /// first entry.
    fn by_weight(&self) -> bool {
        false
    }

    /// Whether weights changed since the queues were last told
    /// ([`rebuild`](Self::rebuild) then).
    #[inline]
    fn dirty(&self) -> bool {
        false
    }

    /// Forgets what was queued and learns it again from `entries`: each
    /// queued entry's CPU, arrival number and key.
    fn rebuild(&mut self, _entries: impl Iterator<Item = (usize, u64, u32)>) {}

    /// Whether a cap holds the entry known by `key` out of the run queues,
    /// and until when.
    fn held(&self, _key: u32) -> Option<u64> {
        None
    }

    /// The entry known by `key` joined `cpu`'s queue with number `arrival`.
    fn queued(&mut self, _cpu: usize, _key: u32, _arrival: u64) {}

    /// The entry known by `key` left `cpu`'s queue other than by a pick.
    fn dequeued(&mut self, _cpu: usize, _key: u32) {}

    /// Of the queues `queues`, the one to take from for `cpu` and the
    /// arrival number of the entry to take there (only
    /// [`by_weight`](Self::by_weight)).
    fn pick(&mut self, _cpu: usize, _queues: Range<usize>) -> Option<(usize, u64)> {
        None
    }

    /// `cpu` found nothing to run.
    fn idle(&mut self, _cpu: usize) {}

    /// The least loaded of the CPUs `allowed`, one bit each: where an entry
    /// that no CPU ran before is queued.
    fn lightest(&self, _allowed: u64) -> usize {
        0
    }

    /// Whether the entry known by `key`, that `cpu` ran last, goes where the
    /// load is less ([`after`](Self::after)): while another domain than its
    /// own has work, and for a while after. The cells of one domain alone go by
    /// the length of the queues.
    fn spreads(&self, _cpu: usize, _key: u32) -> bool {
        false
    }

    /// The CPU of `allowed` to queue the entry known by `key` on, which
    /// comes back from `cpu`, and whether `cpu` has too much, so that a
    /// waiting entry of it is to go too ([`hand_over`](Self::hand_over)).
    fn after(&mut self, cpu: usize, _key: u32, _allowed: u64) -> (usize, bool) {
        (cpu, false)
    }

    /// [`charge`](Self::charge) and then [`queued`](Self::queued) with number
    /// `arrival`, both on `cpu`, for an entry put back after its slice there.
    /// Or `false`, and neither: where a cap counts the entry, it is not known,
    /// or it is time to look for a better CPU ([`after`](Self::after)), the
    /// caller does each apart.
    fn put_back(&mut self, _cpu: usize, _key: u32, _ns: u64, _allowed: u64, _arrival: u64) -> bool {
        false
    }

    /// [`put_back`](Self::put_back) that never looks: while the cells of one
    /// domain alone go by the length of the queues, and `cpu`'s is the one.
    fn stay(&mut self, _cpu: usize, _key: u32, _ns: u64, _arrival: u64) -> bool {
        false
    }

    /// Moves one entry that waits on `cpu` to a better CPU of `allowed` with
    /// number `arrival`: the one that has waited longest for its weight, of a
    /// few looked at. Better is the least loaded, if with the entry it has
    /// less than half of what `cpu` has, or else the one that gave most for
    /// its load, if `cpu` is far behind it. Returns the number the entry had
    /// and its new CPU.
    fn hand_over(&mut self, _cpu: usize, _allowed: u64, _arrival: u64) -> Option<(u64, usize)> {
        None
    }

    /// Lets the caps whose period ended by `now` run again.
    fn release(&mut self, _now: u64) {}

    /// Charges `ns` of CPU time on `cpu`, ending at `now`, to the entry
    /// known by `key`; returns whether it used up a cap
    /// ([`spent`](Self::spent) says which).
    fn charge(&mut self, _cpu: usize, _key: u32, _ns: u64, _now: u64) -> bool {
        false
    }

    /// [`charge`](Self::charge) for work the kernel did, which is no slice.
    fn charge_work(&mut self, _cpu: usize, _key: u32, _ns: u64, _now: u64) -> bool {
        false
    }

    /// The capped nodes whose cap the last charges used up.
    fn spent(&mut self) -> Option<u32> {
        None
    }

    /// When a stop was to end that a change of its cap ends sooner.
    fn sooner(&mut self) -> Option<u64> {
        None
    }

    /// Whether the entry known by `key` counts against `node`'s cap.
    fn under(&self, _key: u32, _node: u32) -> bool {
        false
    }
}

impl Share for () {
    fn new(_cpus: usize) -> Self {}
}

/// Round robin while `None`; by weight once a [`Fair`] is put in.
impl Share for Option<Fair> {
    fn new(_cpus: usize) -> Self {
        None
    }

    fn by_weight(&self) -> bool {
        self.is_some()
    }

    #[inline]
    fn dirty(&self) -> bool {
        self.as_ref().is_some_and(Fair::dirty)
    }

    fn rebuild(&mut self, entries: impl Iterator<Item = (usize, u64, u32)>) {
        if let Some(f) = self {
            f.rebuild(entries);
        }
    }

    #[inline]
    fn held(&self, key: u32) -> Option<u64> {
        self.as_ref()?.held(key)
    }

    #[inline]
    fn queued(&mut self, cpu: usize, key: u32, arrival: u64) {
        if let Some(f) = self {
            f.queued(cpu, key, arrival);
        }
    }

    fn dequeued(&mut self, cpu: usize, key: u32) {
        if let Some(f) = self {
            f.dequeued(cpu, key);
        }
    }

    #[inline]
    fn pick(&mut self, cpu: usize, queues: Range<usize>) -> Option<(usize, u64)> {
        self.as_mut()?.pick(cpu, queues)
    }

    fn idle(&mut self, cpu: usize) {
        if let Some(f) = self {
            f.idle(cpu);
        }
    }

    #[inline]
    fn lightest(&self, allowed: u64) -> usize {
        self.as_ref().map_or(0, |f| f.lightest(allowed))
    }

    #[inline(always)]
    fn spreads(&self, cpu: usize, key: u32) -> bool {
        self.as_ref().is_some_and(|f| f.spreads(cpu, key))
    }

    #[inline]
    fn after(&mut self, cpu: usize, key: u32, allowed: u64) -> (usize, bool) {
        self.as_mut()
            .map_or((cpu, false), |f| f.after(cpu, key, allowed))
    }

    #[inline]
    fn put_back(&mut self, cpu: usize, key: u32, ns: u64, allowed: u64, arrival: u64) -> bool {
        self.as_mut()
            .is_some_and(|f| f.put_back(cpu, key, ns, allowed, arrival))
    }

    #[inline(always)]
    fn stay(&mut self, cpu: usize, key: u32, ns: u64, arrival: u64) -> bool {
        self.as_mut().is_some_and(|f| f.stay(cpu, key, ns, arrival))
    }

    fn hand_over(&mut self, cpu: usize, allowed: u64, arrival: u64) -> Option<(u64, usize)> {
        self.as_mut()?.hand_over(cpu, allowed, arrival)
    }

    #[inline]
    fn release(&mut self, now: u64) {
        if let Some(f) = self {
            f.release(now);
        }
    }

    #[inline]
    fn charge(&mut self, cpu: usize, key: u32, ns: u64, now: u64) -> bool {
        self.as_mut().is_some_and(|f| f.charge(cpu, key, ns, now))
    }

    fn charge_work(&mut self, cpu: usize, key: u32, ns: u64, now: u64) -> bool {
        self.as_mut()
            .is_some_and(|f| f.charge_work(cpu, key, ns, now))
    }

    fn spent(&mut self) -> Option<u32> {
        self.as_mut()?.spent()
    }

    fn sooner(&mut self) -> Option<u64> {
        self.as_mut()?.sooner()
    }

    fn under(&self, key: u32, node: u32) -> bool {
        self.as_ref().is_some_and(|f| f.under(key, node))
    }
}

/// Weights, virtual times and caps, by identifier: entries share the CPUs
/// by weight. Domains, cells and nodes are set when the tree changes,
/// never when a cell runs. A change is learnt before the next pick, from the
/// queued cells of the domains it changed.
#[derive(Debug, Clone)]
pub struct Fair {
    domains: Table<Dom>,
    cells: Table<Member>,
    /// How many of them are no roots, weigh otherwise than by default or
    /// have a cap.
    uneven: usize,
    caps: Vec<Cap>,
    clocks: Vec<Clock>,
    /// The domains present on each CPU by virtual time, while they are many.
    trees: Vec<Tree>,
    /// Those of one CPU while they are put in one.
    order: Vec<Entry>,
    /// The longest slice charged so far, on any CPU, two ticks at most: the
    /// slice a domain's finishing virtual time counts (see [`Share::pick`]).
    longest: u64,
    /// The same with all of its time.
    #[cfg(any(test, feature = "ktest"))]
    lasted: u64,
    /// A longer slice has more to do than its charge: that is
    /// [`longest`](Self::longest), or 0 while a CPU has [`many`](Self::many)
    /// domains.
    limit: u64,
    /// How many domains a pick looks at one by one ([`FEW`]).
    few: usize,
    /// How many domains have a cell with work.
    working: usize,
    /// The CPU time given since a second domain had work: [`ALONE_NS`] at
    /// most.
    alone: u64,
    /// After how much time that a CPU ran a cell that goes back does not
    /// simply stay: [`LOOK_NS`], and always while one domain has had work
    /// alone for [`ALONE_NS`].
    look_ns: u64,
    /// Whether domains changed, or all the queues are to be learnt again.
    dirty: bool,
    /// Whether all are: at first, and when so many leave them that it costs
    /// less.
    whole: bool,
    /// The domains whose weight or cells changed, those without cells whose
    /// places are free then among them.
    changed: Vec<u32>,
    /// The lanes of domains to come ([`Fair::room`]).
    spare: Vec<Vec<Lane>>,
    spent: Vec<u32>,
    /// Old ends of stops that end sooner ([`Share::sooner`]), each once
    /// ([`ends_sooner`]). At most one a cap, which [`Fair::room`] took the
    /// memory for: a change sets the cells first ([`Fair::set_cell`]), then
    /// the caps, so both note the end a cap had before.
    sooner: Vec<u64>,
    /// Whether the last pick was over several queues: a domain's clocks on
    /// them go on as one.
    joint: bool,
    /// The [`reciprocal`] of what all the queues of that pick weigh.
    all: u64,
    /// Queued cells [`Share::dequeued`] walked past since the queues were
    /// last learnt.
    passed: usize,
}

impl Share for Fair {
    fn new(cpus: usize) -> Self {
        Self {
            domains: Table::NEW,
            cells: Table::NEW,
            uneven: 0,
            caps: Vec::new(),
            clocks: alloc::vec![Clock::default(); cpus.max(1)],
            trees: alloc::vec![Tree::default(); cpus.max(1)],
            order: Vec::new(),
            longest: 0,
            #[cfg(any(test, feature = "ktest"))]
            lasted: 0,
            limit: 0,
            few: FEW,
            working: 0,
            alone: ALONE_NS,
            look_ns: 0,
            dirty: true,
            whole: true,
            changed: Vec::new(),
            spare: Vec::new(),
            spent: Vec::new(),
            sooner: Vec::new(),
            joint: false,
            all: 0,
            passed: 0,
        }
    }

    fn by_weight(&self) -> bool {
        true
    }

    #[inline]
    fn dirty(&self) -> bool {
        self.dirty
    }

    fn rebuild(&mut self, entries: impl Iterator<Item = (usize, u64, u32)>) {
        if !self.whole {
            return self.learn_changed();
        }
        self.forget_empty();
        let cpus = self.clocks.len();
        for clock in &mut self.clocks {
            clock.present.clear();
            clock.strays.clear();
            (clock.last, clock.load) = (None, 0);
        }
        self.trees.iter_mut().for_each(Tree::clear);
        for &(_, d) in &self.domains.ids {
            let d = &mut self.domains.places[d as usize];
            d.busy = 0;
            d.lanes.resize_with(cpus, Lane::default);
            for lane in &mut d.lanes {
                lane.heap.clear();
                (lane.listed, lane.count) = (NOWHERE, 0);
            }
            let mut on = d.on;
            while on != 0 {
                let q = on.trailing_zeros() as usize;
                on &= on - 1;
                self.clocks[q].load += d.lanes[q].load;
            }
        }
        for &(_, i) in &self.cells.ids {
            let m = &mut self.cells.places[i as usize];
            if m.runs == NOWHERE {
                m.on = NOWHERE;
            } else {
                self.clocks[m.runs as usize].last = Some(i);
                self.domains[m.dom as usize].add(m.on, m.account.share);
            }
        }
        (self.whole, self.passed) = (false, 0);
        // Often in order: a look at the next few saves a search.
        let mut next = 0;
        for (cpu, arrival, key) in entries {
            crate::looked();
            let near = self.cells.ids[next..].iter().take(8);
            let at = match near.enumerate().find(|(_, e)| e.0 == key) {
                Some((n, _)) => Ok(next + n),
                None => self.cells.ids.binary_search_by_key(&key, |e| e.0),
            };
            next = at.unwrap_or(0);
            let Ok(i) = at.map(|at| self.cells.ids[at].1 as usize) else {
                self.clocks[cpu].strays.push((arrival, key));
                continue;
            };
            let m = &mut self.cells[i];
            // One queued here since before keeps its place.
            let (moved, share) = (m.home != cpu as u32, m.account.share);
            (m.on, m.runs) = (cpu as u32, NOWHERE);
            self.domains[m.dom as usize].add(cpu as u32, share);
            if moved {
                self.move_to(i, cpu);
            }
            self.queue_at(i, cpu, key, arrival);
        }
        self.working = 0;
        for at in 0..self.domains.ids.len() {
            let d = self.domains.ids[at].1 as usize;
            self.working += usize::from(self.domains[d].busy != 0);
            if self.domains[d].on != 0 {
                self.part_out(d);
            }
        }
        self.lone(0);
        // Also where a domain left and no other's part changed.
        for clock in &mut self.clocks {
            clock.set_load(clock.load);
        }
        self.learnt();
    }

    #[inline]
    fn held(&self, key: u32) -> Option<u64> {
        if self.caps.is_empty() {
            return None;
        }
        let m = self.cell(key)?;
        m.capped.iter().filter_map(|&n| self.cap(n)?.until).max()
    }

    #[inline(always)]
    fn queued(&mut self, cpu: usize, key: u32, arrival: u64) {
        if self.dirty && !self.catches_up() {
            return; // learnt again from the queues
        }
        let Some(i) = self.cell_of(cpu, key) else {
            self.clocks[cpu].strays.push((arrival, key));
            return;
        };
        self.count(i, cpu);
        self.move_to(i, cpu);
        self.queue_at(i, cpu, key, arrival);
    }

    fn dequeued(&mut self, cpu: usize, key: u32) {
        if self.dirty && !self.catches_up() {
            return;
        }
        let Some(i) = self.cell_at(key) else {
            self.clocks[cpu].strays.retain(|&(_, k)| k != key);
            return;
        };
        let d = self.cells[i].dom as usize;
        let lane = &mut self.domains[d].lanes[cpu];
        let at = lane.heap.iter().position(|s| {
            crate::looked();
            s.key == key
        });
        if let Some(at) = at {
            lane.remove(at);
            let account = &mut self.cells[i].account;
            lane.queued -= account.share;
            account.leave(lane.clock);
            self.uncount(i);
            self.emptied(d, cpu);
            // Many leave at once (a subtree that ends): learning the queues
            // again, at the next pick, costs less than walking for each.
            self.passed += at;
            self.whole = self.passed > 64 * self.cells.ids.len();
            self.dirty = self.whole;
        }
    }

    /// Of the queued cells of the queues `queues`, the queue and arrival
    /// number of the one for `cpu` to run.
    ///
    /// - Domains, exactly: of those whose virtual time has not passed the
    ///   CPU's (eligible), the one that would end a full slice with the
    ///   least virtual time (worst-case fair weighted queueing, WF2Q+), so
    ///   that a domain's share never strays a slice from its weight's.
    ///   Looks at each domain with work in the queue while they are few, at
    ///   some on each level of a [`Tree`] when not.
    /// - Cells of that domain, approximately: the one that would end a
    ///   full slice with the least virtual time, the top of its heap.
    ///
    /// The earliest arrival on ties: round robin between equals.
    #[inline]
    fn pick(&mut self, cpu: usize, queues: Range<usize>) -> Option<(usize, u64)> {
        self.joint = queues.len() > 1;
        if !self.joint {
            let q = queues.start;
            return self.pick_in(cpu, q).map(|arrival| (q, arrival));
        }
        self.pick_across(cpu, queues)
    }

    #[inline]
    fn release(&mut self, now: u64) {
        for cap in &mut self.caps {
            if cap.until.is_some_and(|t| t <= now) {
                cap.until = None;
            }
        }
    }

    fn idle(&mut self, cpu: usize) {
        self.left(cpu);
    }

    fn lightest(&self, allowed: u64) -> usize {
        // One CPU takes from every queue: in one, all share exactly.
        if self.joint && allowed & 1 != 0 {
            return 0;
        }
        let clocks = self.clocks.iter().enumerate();
        let allowed = clocks.filter(|(c, _)| allowed & 1 << c != 0);
        allowed.min_by_key(|(_, k)| k.load).map_or(0, |(c, _)| c)
    }

    #[inline(always)]
    fn spreads(&self, cpu: usize, key: u32) -> bool {
        let Some(i) = self.cell_of(cpu, key) else {
            return false;
        };
        let own = &self.domains[self.cells[i].dom as usize];
        self.look_ns != 0 || self.working > usize::from(own.busy != 0)
    }

    fn after(&mut self, cpu: usize, key: u32, allowed: u64) -> (usize, bool) {
        self.goes(cpu, self.cell_of(cpu, key), key, allowed)
    }

    #[inline]
    fn put_back(&mut self, cpu: usize, key: u32, ns: u64, allowed: u64, arrival: u64) -> bool {
        let looks = self.clocks[cpu].ran + ns >= self.look_ns || allowed & 1 << cpu == 0;
        !looks && self.put(cpu, key, ns, arrival)
    }

    #[inline(always)]
    fn stay(&mut self, cpu: usize, key: u32, ns: u64, arrival: u64) -> bool {
        self.clocks[cpu].ran %= LOOK_NS;
        self.put(cpu, key, ns, arrival)
    }

    #[cold]
    #[inline(never)]
    fn hand_over(&mut self, cpu: usize, allowed: u64, arrival: u64) -> Option<(u64, usize)> {
        let View {
            light,
            low,
            far,
            lag,
            sum,
            cpus,
        } = self.view(cpu, allowed);
        let here = self.clocks[cpu].load;
        let mut to = light;
        let mut found = self.waits_longest(cpu, arrival, |own, _| much_less(low + own, here));
        if found.is_none() && lag > LAG && self.clocks[far].load < here {
            to = far;
            let came = self.clocks[cpu].came;
            let goes = |own, key| own * cpus <= sum && came != Some(key);
            found = self.waits_longest(cpu, arrival, goes);
            if let Some((d, at)) = found {
                let lane = &self.domains[d as usize].lanes[cpu];
                self.clocks[far].came = Some(lane.heap[at].key);
            }
        }
        let clock = &mut self.clocks[cpu];
        clock.next = (clock.next + LOOKS) % clock.present.len().max(1);
        let (d, at) = found?;
        let lane = &mut self.domains[d as usize].lanes[cpu];
        let slot = lane.remove(at);
        let i = slot.cell as usize;
        lane.queued -= self.cells[i].account.share;
        self.emptied(d as usize, cpu);
        self.count(i, to);
        self.move_to(i, to);
        self.queue_at(i, to, slot.key, arrival);
        Some((slot.arrival, to))
    }

    /// Charges `ns` of CPU time on `cpu`, ending at `now`, to the cell
    /// known by `key`, its domain and its capped nodes.
    #[inline]
    fn charge(&mut self, cpu: usize, key: u32, ns: u64, now: u64) -> bool {
        let Some(i) = self.cell_of(cpu, key) else {
            return false;
        };
        self.lone(self.clocks[cpu].ran / LOOK_NS * LOOK_NS + ns);
        self.clocks[cpu].ran %= LOOK_NS;
        self.charge_at(i, cpu, ns);
        self.charge_caps(i, ns, now)
    }

    /// Paid as a slice is, but the domains' finishing virtual times do not count it
    /// as a slice: however long it took, no domain waits longer for its next
    /// slices.
    #[inline(never)]
    fn charge_work(&mut self, cpu: usize, key: u32, ns: u64, now: u64) -> bool {
        let Some(i) = self.cell_of(cpu, key) else {
            return false;
        };
        self.lone(self.clocks[cpu].ran / LOOK_NS * LOOK_NS + ns);
        self.clocks[cpu].ran %= LOOK_NS;
        self.charge_to(i, cpu, ns);
        let Member { dom, home, .. } = self.cells[i];
        let q = if home == NOWHERE { cpu } else { home as usize };
        self.reorder(dom as usize, q);
        self.charge_caps(i, ns, now)
    }

    fn spent(&mut self) -> Option<u32> {
        self.spent.pop()
    }

    fn sooner(&mut self) -> Option<u64> {
        self.sooner.pop()
    }

    /// Whether the cell known by `key` counts against `node`'s cap.
    fn under(&self, key: u32, node: u32) -> bool {
        self.cell(key).is_some_and(|m| m.capped.contains(&node))
    }
}

impl Fair {
    /// Charges `ns` of CPU time, ending at `now`, to the capped nodes of the
    /// cell at `i`; returns whether it used up a cap.
    #[inline(always)]
    fn charge_caps(&mut self, i: usize, ns: u64, now: u64) -> bool {
        let m = &self.cells[i];
        if m.capped.is_empty() {
            return false;
        }
        let (from, to) = (now.saturating_sub(ns) / PERIOD_NS, now / PERIOD_NS);
        let mut any = false;
        for &node in &m.capped {
            let Ok(c) = self.caps.binary_search_by_key(&node, |c| c.node) else {
                continue;
            };
            let cap = &mut self.caps[c];
            // The periods a slice spans are its own to spend.
            cap.pay(from);
            cap.used = cap.used.saturating_add(ns);
            cap.pay(to);
            let held = cap.until.is_some();
            cap.stop();
            if cap.until.is_some() && !held {
                self.spent.push(node);
                any = true;
            }
        }
        any
    }
}

/// Whether a CPU that would have a load of `there` has so much less than
/// `here` that a cell goes over: less than half. For less, it would soon go
/// back, and the least loaded CPUs would always have the same cells.
fn much_less(there: u64, here: u64) -> bool {
    there < here / 2
}

/// How many slices of its load a CPU may be behind another before a cell
/// goes over.
const LAG: u64 = 8;

/// How many a CPU is counted behind at most: one that has a cell due more
/// than a CPU is behind for good.
const LONGEST_LAG: u64 = 16;

/// How many domains a CPU that has too much looks at for a cell to hand over.
const LOOKS: usize = 64;

/// How long a CPU runs cells before those that go to its queue look for a
/// better one again: cells that yield, sleep or wake more often than this do
/// not pay for a look each time, nor change CPU each time.
/// A power of two, some 0.5 ms.
const LOOK_NS: u64 = 1 << 19;

/// After how much CPU time that one domain alone had work its cells go by the
/// length of the queues.
const ALONE_NS: u64 = 100_000_000;

impl Fair {
    /// How many cells it knows.
    #[allow(clippy::len_without_is_empty, reason = "nobody asks")]
    pub fn len(&self) -> usize {
        self.cells.ids.len()
    }

    /// Room for `cells` cells and `caps` caps in all; in each of `domains`,
    /// for as many cells as it says queued on any one CPU; and for `new`
    /// domains not known yet, of `each` cells.
    pub fn room(
        &mut self,
        room: &mut Room,
        (cells, caps): (usize, usize),
        domains: impl Iterator<Item = (u32, usize)> + Clone,
        (new, each): (usize, usize),
    ) {
        let cpus = self.clocks.len();
        let unknown = domains.clone().filter(|d| self.domains.at(d.0).is_none());
        // Places that are not free yet are taken too.
        let taken = self.domains.places.len() - self.domains.free.len();
        let listed = taken + unknown.count() + new;
        self.cells.room(room, cells);
        room.vec(&mut self.caps, caps);
        room.vec(&mut self.spent, caps);
        room.vec(&mut self.sooner, caps);
        self.domains.room(room, listed);
        room.vec(&mut self.changed, listed);
        for clock in &mut self.clocks {
            room.vec(&mut clock.present, listed);
        }
        for tree in self.trees.iter_mut().filter(|_| listed > FEW) {
            room.vec(&mut tree.nodes, listed);
        }
        if listed > FEW {
            room.vec(&mut self.order, listed);
        }
        room.vec(&mut self.spare, new);
        for i in 0..new {
            if room.take && !room.short && i == self.spare.len() {
                self.spare.push(Vec::new());
            }
            match self.spare.get_mut(i) {
                Some(lanes) => room.lanes(lanes, cpus, each),
                None => room.lanes(&mut Vec::new(), cpus, each),
            }
        }
        for (id, n) in domains {
            match self.domains.at(id) {
                Some(at) => room.lanes(&mut self.domains[at].lanes, cpus, n),
                None => {
                    let mut lanes = Vec::new();
                    room.lanes(&mut lanes, cpus, n);
                    if room.take && !room.short {
                        self.domains.add(id, Dom::new(id, lanes));
                    }
                }
            }
        }
    }

    /// Sets the CPU weight of `domain` (1 to 10,000): domains share each
    /// CPU in proportion to their weights.
    pub(crate) fn set_domain(&mut self, domain: u32, weight: u32) {
        let d = self.domain_at(domain);
        let weight = u64::from(weight.max(1)) * PARTS;
        if self.domains[d].weight != weight {
            self.domains[d].weight = weight;
            self.change(d);
        }
    }

    /// Shares the cell known by `key` by weight: it belongs to `domain`,
    /// has `share` of its domain's time, beside the domain's others, and
    /// counts against the caps of the `capped` nodes.
    #[cfg(test)]
    pub fn set_cell(&mut self, key: u32, domain: u32, share: u64, capped: Vec<u32>) {
        let d = self.domain_at(domain);
        let Some(i) = self.cells.at(key) else {
            return self.know(key, d, share, capped);
        };
        self.cells[i].capped.reserve(capped.len());
        self.set_capped(i, &capped);
        match self.cells[i].dom == d as u32 {
            true => self.set_share(i, share),
            false => self.change_domain(i, d, share),
        }
    }

    /// A cell comes to the domain at `d`.
    fn know(&mut self, key: u32, d: usize, share: u64, capped: Vec<u32>) {
        let member = Member {
            key,
            dom: d as u32,
            home: NOWHERE,
            on: NOWHERE,
            runs: NOWHERE,
            account: Account::new(share),
            capped,
            up: NOWHERE,
            weight: DEFAULT_WEIGHT,
            below: 0,
            limited: false,
        };
        self.cells.add(key, member);
        self.domains[d].cells += 1;
        self.change(d);
    }

    /// The cell at `i` counts against the caps of `nodes`.
    fn set_capped(&mut self, i: usize, nodes: &[u32]) {
        if self.cells[i].capped == nodes {
            return;
        }
        // Out from under a stopped node, it does not wait for its end.
        let stop = |node: u32| {
            let at = self.caps.binary_search_by_key(&node, |c| c.node).ok()?;
            self.caps[at].until
        };
        for &node in &self.cells[i].capped {
            if !nodes.contains(&node)
                && let Some(until) = stop(node)
            {
                ends_sooner(&mut self.sooner, until);
            }
        }
        let capped = &mut self.cells[i].capped;
        capped.clear();
        capped.extend_from_slice(nodes);
    }

    /// The cell at `i` has `share` of its domain's time.
    fn set_share(&mut self, i: usize, share: u64) {
        let share = share.max(1);
        let m = &self.cells[i];
        let (d, on, queued) = (m.dom as usize, m.on, m.is_queued());
        if m.account.share == share {
            return;
        }
        self.shift(i, on, NOWHERE);
        let m = &mut self.cells[i];
        let lane = self.domains[d].lanes.get(m.home as usize);
        match lane.map(|l| l.clock) {
            Some(clock) => m.account.reweigh(share, clock),
            None => m.account = Account::new(share),
        }
        self.shift(i, NOWHERE, on);
        self.mix(d, queued);
    }

    /// The cell at `i` goes to another domain, at `d`, to have `share` there.
    fn change_domain(&mut self, i: usize, d: usize, share: u64) {
        let m = &self.cells[i];
        let (from, on, queued) = (m.dom as usize, m.on, m.is_queued());
        self.shift(i, on, NOWHERE);
        let m = &mut self.cells[i];
        (m.dom, m.home, m.account) = (d as u32, NOWHERE, Account::new(share));
        self.domains[from].cells -= 1;
        self.domains[d].cells += 1;
        self.change(d);
        self.shift(i, NOWHERE, on);
        self.mix(from, queued);
    }

    /// The CPU time charged so far to `domain`, exactly (in-kernel tests
    /// compare domains by it).
    #[cfg(any(test, feature = "ktest"))]
    pub fn domain_charged_ns(&self, domain: u32) -> Option<u64> {
        Some(self.domains[self.domains.at(domain)?].charged)
    }

    /// The longest slice charged so far (in-kernel tests bound by it what
    /// runs past a cap).
    #[cfg(any(test, feature = "ktest"))]
    pub fn longest_slice_ns(&self) -> u64 {
        self.lasted
    }

    /// The longest slice as the domains count it: two ticks at most.
    #[cfg(any(test, feature = "ktest"))]
    pub fn counted_slice_ns(&self) -> u64 {
        self.longest
    }

    /// Forgets the cells and capped nodes whose identifier `keep` refuses
    /// (they left the tree), and the domains none of the others is in;
    /// [`Scheduler::unhold`] follows.
    ///
    /// [`Scheduler::unhold`]: crate::Scheduler::unhold
    fn retain(&mut self, keep: impl Fn(u32) -> bool) {
        // Taken out while it changes the rest, and put back.
        let mut ids = core::mem::take(&mut self.cells.ids);
        ids.retain(|&(key, i)| {
            let kept = keep(key);
            if !kept {
                self.forget(i as usize);
            }
            kept
        });
        self.cells.ids = ids;
        let sooner = &mut self.sooner;
        self.caps.retain(|c| {
            let kept = keep(c.node);
            if !kept && let Some(until) = c.until {
                ends_sooner(sooner, until);
            }
            kept
        });
        let mut ids = core::mem::take(&mut self.domains.ids);
        ids.retain(|&(_, d)| {
            let kept = self.domains[d as usize].cells != 0;
            if !kept {
                self.change(d as usize); // its place is free then
            }
            kept
        });
        self.domains.ids = ids;
    }

    /// The cell at `i` is gone: its place is free for another.
    fn forget(&mut self, i: usize) {
        let Member { dom, on, .. } = self.cells[i];
        let queued = self.cells[i].is_queued();
        self.shift(i, on, NOWHERE);
        self.set_link(i, NOWHERE, self.cells[i].weight);
        self.uneven -= usize::from(!links::is_even(&self.cells[i]));
        let m = &mut self.cells[i];
        (m.key, m.on, m.runs) = (NOWHERE, NOWHERE, NOWHERE);
        m.capped = Vec::new();
        self.cells.free.push(i as u32);
        self.domains[dom as usize].cells -= 1;
        self.mix(dom as usize, queued);
    }

    /// Domain `d` changed: to learn before the next pick.
    fn change(&mut self, d: usize) {
        self.dirty = true;
        if !core::mem::replace(&mut self.domains[d].changed, true) {
            self.changed.push(d as u32);
        }
    }

    /// So did a cell of it, `queued` or not: its lanes keep their order if it
    /// is not.
    fn mix(&mut self, d: usize, queued: bool) {
        self.domains[d].mixed |= queued;
        self.change(d);
    }

    /// Sets or removes the CPU cap of `node`: at most `cap_ns` of CPU time
    /// per [`PERIOD_NS`] for the cells that name it. What it owes at `now`
    /// stays, unless the cap goes; [`Scheduler::unhold`] follows.
    ///
    /// [`Scheduler::unhold`]: crate::Scheduler::unhold
    pub(crate) fn set_cap(&mut self, node: u32, cap_ns: Option<u64>, now: u64) {
        let at = self.caps.binary_search_by_key(&node, |c| c.node);
        match (cap_ns, at) {
            (Some(budget), Ok(at)) if self.caps[at].budget != budget => {
                if let Some(until) = self.caps[at].set_budget(budget, now / PERIOD_NS) {
                    ends_sooner(&mut self.sooner, until);
                }
            }
            (Some(_), Ok(_)) => {}
            (Some(budget), Err(at)) => self.caps.insert(
                at,
                Cap {
                    node,
                    budget,
                    period: 0,
                    used: 0,
                    until: None,
                },
            ),
            (None, Ok(at)) => {
                if let Some(until) = self.caps.remove(at).until {
                    ends_sooner(&mut self.sooner, until);
                }
            }
            (None, Err(_)) => {}
        }
    }

    /// Capped nodes end and cells below them are kept: of each `(from, to,
    /// parts, budget)`, `to`, with a cap of `budget` now, owes an even part,
    /// one of `parts`, of what `from` owes at `now`, or what it owes itself
    /// if that is more (design D3 of `owe-cap-overrun`), and pays it by
    /// `budget` from `now` on: the shares may follow only later. Without
    /// memory for its record, it owes nothing yet. [`Scheduler::unhold`]
    /// follows if a `budget` may be more than before.
    ///
    /// [`Scheduler::unhold`]: crate::Scheduler::unhold
    pub fn hand_down(&mut self, parts: impl Iterator<Item = (u32, u32, u32, u64)>, now: u64) {
        let (period, known) = (now / PERIOD_NS, self.caps.len());
        for (from, to, parts, budget) in parts {
            let at = |caps: &[Cap], node| {
                let found = caps[..known].binary_search_by_key(&node, |c| c.node);
                found.ok()
            };
            let Some(from) = at(&self.caps, from) else {
                continue;
            };
            self.caps[from].pay(period);
            let owed = self.caps[from].used / u64::from(parts.max(1));
            let known = at(&self.caps, to);
            if let Some(to) = known
                && let Some(until) = self.caps[to].set_budget(budget, period)
            {
                ends_sooner(&mut self.sooner, until);
            }
            if owed == 0 {
                continue;
            }
            // Those of one cell come together.
            let last = self.caps.len() - 1;
            let to = match known {
                Some(at) => at,
                None if self.caps[last].node == to => last,
                None => {
                    let room = last + 2;
                    if self.caps.try_reserve(1).is_err()
                        || self.spent.try_reserve(room).is_err()
                        || self.sooner.try_reserve(room).is_err()
                    {
                        continue;
                    }
                    self.caps.push(Cap {
                        node: to,
                        budget,
                        period,
                        used: 0,
                        until: None,
                    });
                    last + 1
                }
            };
            let cap = &mut self.caps[to];
            if owed > cap.used {
                cap.used = owed;
                cap.stop();
            }
        }
        self.caps.sort_unstable_by_key(|c| c.node);
    }

    /// No node has a cap any more; [`Scheduler::unhold`] follows.
    ///
    /// [`Scheduler::unhold`]: crate::Scheduler::unhold
    pub fn uncap(&mut self) {
        for until in self.caps.drain(..).filter_map(|c| c.until) {
            ends_sooner(&mut self.sooner, until);
        }
    }

    /// [`pick`](Share::pick) from `cpu`'s own queue or one other queue
    /// `q`: the domains with work there, one pass.
    #[inline]
    fn pick_in(&mut self, cpu: usize, q: usize) -> Option<u64> {
        let here = &mut self.clocks[q];
        if !here.strays.is_empty() {
            return Some(self.stray(q));
        }
        let d = match *here.present.as_slice() {
            [] => return None,
            // One domain with work: it runs, and the clock catches up.
            [d] if !self.domains[d as usize].lanes[q].heap.is_empty() => {
                let vtime = self.domains[d as usize].lanes[q].account.vtime;
                let on = later(here.vtime, vtime);
                here.jumped = here.jumped.wrapping_add(on.wrapping_sub(here.vtime));
                here.vtime = on;
                d as usize
            }
            _ if self.limit == 0 => self.first(q)?,
            _ => self.choose(q)?,
        };
        Some(self.take(d, cpu, q))
    }

    /// Takes the first cell of domain `d` in queue `q`, for `cpu` to run;
    /// returns its arrival number.
    #[inline(always)]
    fn take(&mut self, d: usize, cpu: usize, q: usize) -> u64 {
        self.left(cpu);
        let dom = &mut self.domains[d];
        dom.home = q as u32;
        let lane = &mut dom.lanes[q];
        let slot = lane.remove(0);
        let m = &mut self.cells[slot.cell as usize];
        m.runs = cpu as u32;
        if !lane.heap.is_empty() {
            lane.queued -= m.account.share;
        }
        let seen = self.clocks[q].jumped;
        let clock = &mut self.clocks[cpu];
        (clock.last, clock.seen) = (Some(slot.cell), seen);
        slot.arrival
    }

    /// [`choose`](Self::choose) while the domains of `q` are in a tree.
    #[inline(never)]
    fn first(&mut self, q: usize) -> Option<usize> {
        if let Some(d) = self.trees[q].taken.take() {
            self.emptied(d as usize, q);
        }
        if !self.many(q) {
            return self.choose(q); // few are left
        }
        if !self.trees[q].on {
            self.gather(q);
        }
        let (clock, tree) = (&mut self.clocks[q], &mut self.trees[q]);
        let (d, now) = tree.first(clock.vtime)?;
        clock.jumped = clock.jumped.wrapping_add(now.wrapping_sub(clock.vtime));
        (clock.vtime, tree.taken) = (now, Some(d));
        Some(d as usize)
    }

    /// The domain to run of the several with work in queue `q`, by that
    /// queue's virtual time (and the domains whose lane there emptied leave
    /// its list).
    #[inline(always)]
    fn choose(&mut self, q: usize) -> Option<usize> {
        let clock = &mut self.clocks[q];
        let now = clock.vtime;
        // The eligible domain that would finish a slice first.
        let mut best = None::<(u64, u32)>;
        let mut i = 0;
        while let Some(&d) = clock.present.get(i) {
            let lane = &mut self.domains[d as usize].lanes[q];
            if lane.heap.is_empty() {
                lane.listed = NOWHERE;
                clock.present.swap_remove(i);
                if let Some(&last) = clock.present.get(i) {
                    self.domains[last as usize].lanes[q].listed = i as u32;
                }
                continue;
            }
            i += 1;
            let Paced { vtime, slice, .. } = lane.account;
            let finish = vtime.wrapping_add(slice);
            if !before(now, vtime) && best.is_none_or(|(f, _)| before(finish, f)) {
                best = Some((finish, d));
            }
        }
        match best {
            Some((_, d)) => Some(d as usize),
            None => self.least(q..q + 1).map(|(_, d)| d),
        }
    }

    /// Of the domains with work in queues `queues`, none eligible, the one
    /// least ahead of its queue's clock (then finishing first, then first
    /// listed), and its queue: the clocks move on by as much.
    #[cold]
    #[inline(never)]
    fn least(&mut self, queues: Range<usize>) -> Option<(usize, usize)> {
        let mut low = None::<(u64, u64, usize, u32)>;
        for q in queues.clone() {
            let clock = &self.clocks[q];
            for &d in &clock.present {
                let lane = &self.domains[d as usize].lanes[q];
                if lane.heap.is_empty() {
                    continue;
                }
                let lead = lane.account.vtime.wrapping_sub(clock.vtime);
                let slice = lane.account.slice;
                if low.is_none_or(|(l, s, ..)| (lead, slice) < (l, s)) {
                    low = Some((lead, slice, q, d));
                }
            }
        }
        let (lead, _, q, d) = low?;
        for clock in &mut self.clocks[queues] {
            clock.vtime = clock.vtime.wrapping_add(lead);
            clock.jumped = clock.jumped.wrapping_add(lead);
        }
        Some((q, d as usize))
    }

    /// [`pick`](Share::pick) over several queues (one CPU stepping through
    /// every queue): a domain's parts in them count each by itself.
    #[inline(never)]
    fn pick_across(&mut self, cpu: usize, queues: Range<usize>) -> Option<(usize, u64)> {
        if self.limit == 0 {
            queues.clone().for_each(|q| self.trees[q].clear());
            self.set_limit();
        }
        for q in queues.clone() {
            if !self.clocks[q].strays.is_empty() {
                return Some((q, self.stray(q)));
            }
        }
        let (mut load, mut best) = (0, None::<(u64, usize, u32)>);
        for q in queues.clone() {
            let clock = &self.clocks[q];
            load += clock.load;
            for &d in &clock.present {
                let lane = &self.domains[d as usize].lanes[q];
                if lane.heap.is_empty() {
                    continue;
                }
                let lead = lane.account.vtime.wrapping_sub(clock.vtime);
                let finish = lead.wrapping_add(lane.account.slice);
                if !before(0, lead) && best.is_none_or(|(f, ..)| before(finish, f)) {
                    best = Some((finish, q, d));
                }
            }
        }
        self.all = reciprocal(load);
        let (q, d) = match best {
            Some((_, q, d)) => (q, d as usize),
            None => self.least(queues)?,
        };
        Some((q, self.take(d, cpu, q)))
    }

    /// Where the cell at `i`, known by `key`, goes from `cpu`, and whether
    /// `cpu` has so much that others should go too ([`Share::after`]):
    ///
    /// - To the least loaded CPU, if with the cell that has less than half of
    ///   what `cpu` has ([`much_less`]).
    /// - Or to the CPU whose load got the most time for its weight
    ///   ([`Clock::pace`]), if `cpu` is more than [`LAG`] slices behind it
    ///   and has more load: where no way to fill the queues is even, cells
    ///   take turns in the better ones. Not one alone on `cpu`, nor the one
    ///   that came last for this.
    ///
    /// A cell on a CPU outside its set always goes, and nothing else does then:
    /// no cell that waits there is of its set.
    #[inline]
    fn goes(&mut self, cpu: usize, i: Option<usize>, key: u32, allowed: u64) -> (usize, bool) {
        // Seldom: however often its cells yield, sleep or wake.
        if self.clocks[cpu].ran < LOOK_NS && allowed & 1 << cpu != 0 {
            return (cpu, false);
        }
        self.look(cpu, i, key, allowed)
    }

    /// [`goes`](Self::goes), as it is time to look.
    #[inline(never)]
    fn look(&mut self, cpu: usize, i: Option<usize>, key: u32, allowed: u64) -> (usize, bool) {
        if self.clocks.len() == 1 || self.joint && allowed & 1 << cpu != 0 {
            return (cpu, false);
        }
        let View {
            light,
            low,
            far,
            lag,
            ..
        } = self.view(cpu, allowed);
        if allowed & 1 << cpu == 0 {
            return (light, false);
        }
        let here = &mut self.clocks[cpu];
        let load = here.load;
        if lag > LONGEST_LAG {
            let slice = paced(crate::SLICE_NS, here.inv);
            here.set_pace(here.pace().wrapping_add((lag - LONGEST_LAG) * slice));
        }
        if light == cpu && lag <= LAG {
            return (cpu, false);
        }
        let Some(i) = i else {
            return (cpu, false);
        };
        let counts = self.cells[i].on;
        let own = match counts {
            NOWHERE => self.would_weigh(i),
            _ => self.weighs(i),
        };
        if much_less(low + own, load) {
            return (light, much_less(low, load));
        }
        let ran = counts == cpu as u32;
        let alone = ran && own == load;
        let behind = lag > LAG && !alone && self.clocks[far].load < load;
        // One that ran leaves what it owes to those that stay, as credit: a
        // small one lets one that waits go instead.
        let small = ran && 8 * own < load;
        if behind && !small && self.clocks[cpu].came != Some(key) {
            self.clocks[far].came = Some(key);
            return (far, much_less(low, load));
        }
        (cpu, much_less(low, load) || behind && small)
    }

    /// The CPUs `allowed` as `cpu` sees them.
    fn view(&self, cpu: usize, allowed: u64) -> View {
        let (mut light, mut low) = (cpu, u64::MAX);
        if allowed & 1 << cpu != 0 {
            low = self.clocks[cpu].load;
        }
        let pace = self.clocks[cpu].pace();
        let (mut far, mut most) = (cpu, pace);
        let (mut sum, mut cpus) = (0, 0);
        for (c, clock) in self.clocks.iter().enumerate() {
            if allowed & 1 << c == 0 {
                continue;
            }
            (sum, cpus) = (sum + clock.load, cpus + 1);
            if clock.load < low {
                (light, low) = (c, clock.load);
            }
            if clock.load != 0 && before(most, clock.pace()) {
                (far, most) = (c, clock.pace());
            }
        }
        let slice = paced(crate::SLICE_NS, self.clocks[cpu].inv).max(1);
        View {
            light,
            low,
            far,
            lag: most.wrapping_sub(pace).div_ceil(slice),
            sum,
            cpus,
        }
    }

    /// Of the cells that wait on `cpu` and may go, by what they weigh and
    /// their key, the one that has waited longest for its weight, by how many
    /// joined a queue since: its domain and place there. It looks at
    /// [`LOOKS`] domains, on from where it last stopped, and at the first
    /// three of each: two at most are too heavy to go to a CPU with less than
    /// a sixth of the load.
    fn waits_longest(
        &self,
        cpu: usize,
        arrival: u64,
        goes: impl Fn(u64, u32) -> bool,
    ) -> Option<(u32, usize)> {
        let clock = &self.clocks[cpu];
        let (mut most, mut found) = (0, None);
        let domains = clock.present.iter().cycle().skip(clock.next);
        for &d in domains.take(clock.present.len().min(LOOKS)) {
            let heap = &self.domains[d as usize].lanes[cpu].heap;
            for (at, slot) in heap.iter().enumerate().take(3) {
                let own = self.weighs(slot.cell as usize);
                let waits = u128::from(own) * u128::from(arrival - slot.arrival);
                if waits > most && goes(own, slot.key) {
                    (most, found) = (waits, Some((d, at)));
                }
            }
        }
        found
    }

    /// The cell at `i` counts on `cpu` from now on, and nowhere else: it is
    /// to be queued there.
    #[inline]
    fn count(&mut self, i: usize, cpu: usize) {
        let m = &mut self.cells[i];
        m.runs = NOWHERE;
        let from = core::mem::replace(&mut m.on, cpu as u32);
        if from == cpu as u32 {
            return;
        }
        if from == NOWHERE || m.home != from {
            // It comes, or is new in its domain.
            return self.recount(i, from, cpu as u32);
        }
        self.carry(i, from as usize, cpu);
    }

    /// The cell at `i`, that counted on `from` and always had work, counts
    /// on `to`. All it is owed, or owes, goes along: by its domain's clock,
    /// and its part of what its domain is owed or owes there. What the other
    /// cells of its domain are owed on either CPU stays the same.
    #[cold]
    #[inline(never)]
    fn carry(&mut self, i: usize, from: usize, to: usize) {
        let Member { dom, account, .. } = &self.cells[i];
        let (d, share, vtime) = (*dom as usize, account.share, account.vtime);
        let (lane, clock) = (&mut self.domains[d].lanes[from], self.clocks[from].vtime);
        let all = lane.account.balance(clock);
        let own = time(lane.even(all).wrapping_sub(vtime) as i128, share);
        let rest = match lane.count - share {
            0 => 0,
            _ => all - own,
        };
        lane.settle(rest, lane.count - share, clock);
        self.recount(i, from as u32, to as u32);
        let (lane, clock) = (&mut self.domains[d].lanes[to], self.clocks[to].vtime);
        let all = lane.account.balance(clock);
        if lane.count > share {
            // As before it came: its share does not count yet.
            lane.count -= share;
            let even = lane.even(all);
            lane.settle(all + own, lane.count + share, clock);
            lane.count += share;
            self.cells[i].account.vtime = even.wrapping_sub(virt(own, share) as u128);
        } else {
            lane.account.set_balance(all + own, clock);
            self.cells[i].account.vtime = lane.clock;
        }
        let m = &mut self.cells[i];
        m.account.owed = lane.clock.saturating_sub(m.account.vtime);
        m.home = to as u32;
        self.reorder(d, from);
        self.reorder(d, to);
    }

    /// The cell at `i` neither is queued nor runs any more.
    fn uncount(&mut self, i: usize) {
        let m = &mut self.cells[i];
        m.runs = NOWHERE;
        let from = core::mem::replace(&mut m.on, NOWHERE);
        if from != NOWHERE {
            self.recount(i, from, NOWHERE);
        }
    }

    /// `cpu` looks for a cell to run: the last one it took, if it did not
    /// come back, sleeps, waits or ended.
    #[inline]
    fn left(&mut self, cpu: usize) {
        if let Some(i) = self.clocks[cpu].last
            && self.cells[i as usize].runs == cpu as u32
        {
            self.uncount(i as usize);
        }
    }

    /// How long one domain has had work alone, `ns` later: whether by weight
    /// or by the length of the queues. Not at once, as the cells of one that
    /// comes and goes would find the queues filled by one rule under the
    /// other, over and over.
    #[inline]
    fn lone(&mut self, ns: u64) {
        self.alone = match self.working {
            0 | 1 => (self.alone + ns).min(ALONE_NS),
            _ => 0,
        };
        self.look_ns = if self.alone < ALONE_NS { LOOK_NS } else { 0 };
    }

    /// The cell at `i` counted on `from` and counts on `to`.
    #[inline(never)]
    fn recount(&mut self, i: usize, from: u32, to: u32) {
        self.shift(i, from, to);
        self.lone(0);
        self.part_out(self.cells[i].dom as usize);
    }

    /// [`recount`](Self::recount), but for the parts of its domain's weight.
    #[inline(always)]
    fn shift(&mut self, i: usize, from: u32, to: u32) {
        let Member { dom, account, .. } = &self.cells[i];
        let (dom, share) = (&mut self.domains[*dom as usize], account.share);
        let had = dom.busy != 0;
        if from != NOWHERE {
            dom.busy -= share;
            dom.lanes[from as usize].count -= share;
        }
        if to != NOWHERE {
            dom.add(to, share);
        }
        self.working = self.working + usize::from(dom.busy != 0) - usize::from(had);
    }

    /// Learns the changes, if not all is to be learnt again.
    #[cold]
    fn catches_up(&mut self) -> bool {
        if !self.whole {
            self.learn_changed();
        }
        !self.whole
    }

    /// Learns what changed since the last pick, from the queued cells of the
    /// domains that changed only: each is in the lane of its domain, and by
    /// its share; and each domain's weight is parted by the cells it has.
    fn learn_changed(&mut self) {
        for q in 0..self.clocks.len() {
            // Queued before they were known.
            for at in (0..self.clocks[q].strays.len()).rev() {
                let (arrival, key) = self.clocks[q].strays[at];
                if let Some(i) = self.cells.at(key) {
                    self.clocks[q].strays.remove(at);
                    self.enter(i, q, arrival);
                }
            }
        }
        for at in 0..self.changed.len() {
            let d = self.changed[at] as usize;
            if core::mem::take(&mut self.domains[d].mixed) {
                (0..self.clocks.len()).for_each(|q| self.sift(d, q));
            }
        }
        for at in 0..self.changed.len() {
            let d = self.changed[at] as usize;
            if self.domains[d].on != 0 {
                self.part_out(d);
            }
            for q in 0..self.domains[d].lanes.len() {
                let at = self.domains[d].lanes[q].listed;
                if self.domains[d].cells == 0 && at != NOWHERE {
                    self.unlist(q, at as usize);
                }
            }
        }
        self.forget_empty();
        self.lone(0);
        self.learnt();
    }

    /// All is learnt.
    fn learnt(&mut self) {
        self.dirty = false;
        self.set_limit();
    }

    /// The changes are learnt: the places of the domains that went are free.
    fn forget_empty(&mut self) {
        while let Some(d) = self.changed.pop() {
            let dom = &mut self.domains[d as usize];
            (dom.changed, dom.mixed) = (false, false);
            let id = dom.id;
            if self.domains.at(id) != Some(d as usize) {
                self.domains[d as usize].lanes = Vec::new();
                self.domains.free.push(d);
            }
        }
    }

    /// Takes the domain at `at` out of those present on CPU `q`.
    fn unlist(&mut self, q: usize, at: usize) {
        let present = &mut self.clocks[q].present;
        let d = present.swap_remove(at);
        if let Some(&last) = present.get(at) {
            self.domains[last as usize].lanes[q].listed = at as u32;
        }
        self.domains[d as usize].lanes[q].listed = NOWHERE;
        if self.trees[q].on {
            self.trees[q].remove(d);
            // Not at once: a few that come and go do not turn it over.
            if self.clocks[q].present.len() < self.few / 2 {
                self.trees[q].clear();
                self.set_limit();
            }
        }
    }

    /// The queued cell at `i`, new in its domain, enters its lane on `cpu`.
    fn enter(&mut self, i: usize, cpu: usize, arrival: u64) {
        self.settle(i, cpu);
        self.queue_at(i, cpu, self.cells[i].key, arrival);
    }

    /// The cell at `i`, queued on `cpu`, counts there, by its lane's clock.
    fn settle(&mut self, i: usize, cpu: usize) {
        if self.cells[i].on != cpu as u32 {
            self.shift(i, self.cells[i].on, cpu as u32);
        }
        (self.cells[i].on, self.cells[i].runs) = (cpu as u32, NOWHERE);
        if self.cells[i].home != cpu as u32 {
            self.move_to(i, cpu);
        }
    }

    /// Puts what is queued in domain `d`'s lane on `cpu` in its place again:
    /// those of other domains now go to them, those of no known cell run
    /// first.
    fn sift(&mut self, d: usize, cpu: usize) {
        let mut heap = core::mem::take(&mut self.domains[d].lanes[cpu].heap);
        let (mut queued, strays) = (0, self.clocks[cpu].strays.len());
        heap.retain_mut(|slot| {
            crate::looked();
            let i = match self.cells[slot.cell as usize].key == slot.key {
                true => Some(slot.cell as usize),
                false => self.cells.at(slot.key), // forgotten, and back
            };
            let Some(i) = i else {
                self.clocks[cpu].strays.push((slot.arrival, slot.key));
                return false;
            };
            if self.cells[i].dom != d as u32 {
                self.enter(i, cpu, slot.arrival);
                return false;
            }
            // Or it left the domain, and came back.
            slot.cell = i as u32;
            self.settle(i, cpu);
            let m = &self.cells[i];
            queued += m.account.share;
            slot.finish = m.account.finish();
            true
        });
        if self.clocks[cpu].strays.len() > strays {
            self.clocks[cpu].strays.sort_unstable();
        }
        let lane = &mut self.domains[d].lanes[cpu];
        (lane.heap, lane.queued) = (heap, queued);
        lane.order();
        self.emptied(d, cpu);
    }

    /// Parts the weight of domain `d` anew among the CPUs, by the shares of
    /// its cells that count on each.
    fn part_out(&mut self, d: usize) {
        let dom = &mut self.domains[d];
        let (cpus, mut on, mut comes) = (self.clocks.len(), dom.on, 0u64);
        while on != 0 {
            let q = on.trailing_zeros() as usize;
            on &= on - 1;
            let (lane, clock) = (&mut dom.lanes[q], &mut self.clocks[q]);
            let load = match lane.count {
                0 => 0,
                count => part(dom.weight, count, dom.busy, cpus),
            };
            let was = core::mem::replace(&mut lane.load, load);
            if load == was {
                continue;
            }
            clock.set_load(clock.load - was + load);
            if load == 0 {
                dom.on &= !(1 << q);
                dom.leave(q, clock.vtime);
                continue;
            }
            if load != lane.account.weight {
                lane.account.reweigh(load, clock.vtime, self.longest);
            }
            comes |= u64::from(was == 0) << q;
        }
        while comes != 0 {
            dom.come(comes.trailing_zeros() as usize, &self.clocks);
            comes &= comes - 1;
        }
        if self.limit == 0 {
            (0..cpus).for_each(|q| self.reorder(d, q));
        }
    }

    /// What the cell at `i` adds to the load of the CPU it counts on.
    fn weighs(&self, i: usize) -> u64 {
        let Member {
            dom, on, account, ..
        } = &self.cells[i];
        let lane = &self.domains[*dom as usize].lanes[*on as usize];
        match lane.count == account.share {
            true => lane.load,
            false => {
                let own = u128::from(lane.load) * u128::from(account.share);
                (own / u128::from(lane.count)) as u64
            }
        }
    }

    /// What the cell at `i`, that counts nowhere, would add.
    fn would_weigh(&self, i: usize) -> u64 {
        let Member { dom, account, .. } = &self.cells[i];
        let dom = &self.domains[*dom as usize];
        let (share, busy) = (account.share, dom.busy + account.share);
        part(dom.weight, share, busy, self.clocks.len())
    }

    /// The clock of the queue the cell at `i` counts in jumped by `jumped`
    /// while `cpu` ran it: to the first of those that waited, as no CPU time
    /// was given. The cell is not owed any for that.
    #[cold]
    #[inline(never)]
    fn pass_over(&mut self, i: usize, cpu: usize, jumped: u64) {
        let Member { dom, home, .. } = self.cells[i];
        let clock = &self.clocks[home as usize];
        let (now, seen) = (clock.vtime, clock.jumped);
        let account = &mut self.domains[dom as usize].lanes[home as usize].account;
        if before(account.vtime, now) {
            let owed = now.wrapping_sub(account.vtime);
            account.vtime = account.vtime.wrapping_add(jumped.min(owed));
        }
        self.clocks[cpu].seen = seen;
    }

    /// Charges `ns` of CPU time on `cpu` to the cell at `i` and its
    /// domain, not its caps.
    #[inline(always)]
    fn charge_at(&mut self, i: usize, cpu: usize, ns: u64) {
        let home = self.cells[i].home as usize;
        if let Some(clock) = self.clocks.get(home) {
            let jumped = clock.jumped.wrapping_sub(self.clocks[cpu].seen);
            if jumped != 0 {
                self.pass_over(i, cpu, jumped);
            }
        }
        self.charge_on(i, cpu, ns);
    }

    /// Charges `ns` to the cell known by `key`, which ran on `cpu`, and queues
    /// it there with number `arrival`. Or neither, and `false`: if a cap
    /// counts it, it was queued elsewhere last, or the clock jumped meanwhile.
    #[inline(always)]
    fn put(&mut self, cpu: usize, key: u32, ns: u64, arrival: u64) -> bool {
        let Some(i) = self.cell_of(cpu, key) else {
            return false;
        };
        let m = &mut self.cells[i];
        // Where it was last queued, it counts as long as it runs.
        let here = m.home == cpu as u32;
        debug_assert!(!here || m.on == m.home);
        let clock = &self.clocks[cpu];
        if !here || !m.capped.is_empty() || clock.jumped != clock.seen {
            return false;
        }
        m.runs = NOWHERE;
        self.charge_on(i, cpu, ns);
        self.queue_at(i, cpu, key, arrival);
        true
    }

    /// [`charge_at`](Self::charge_at) where the clock did not jump meanwhile.
    #[inline(always)]
    fn charge_on(&mut self, i: usize, cpu: usize, ns: u64) {
        self.charge_to(i, cpu, ns);
        if ns > self.limit {
            self.charged(i, cpu, ns);
        }
    }

    /// The cell at `i` was charged more than any before, or while a CPU has
    /// its domains in a tree, where its own goes to its place. The domains'
    /// finishing virtual times count the longest slice from now on, of two
    /// ticks at most, rounded up by a sixteenth at most so that it cannot
    /// grow often.
    #[inline(never)]
    fn charged(&mut self, i: usize, cpu: usize, ns: u64) {
        #[cfg(any(test, feature = "ktest"))]
        {
            self.lasted = self.lasted.max(rounded(ns));
        }
        let slice = ns.min(TWO_TICKS_NS);
        if slice > self.longest {
            self.longest = rounded(slice);
            for lane in self.domains.places.iter_mut().flat_map(|d| &mut d.lanes) {
                lane.account.slice = paced(self.longest, lane.account.inv);
            }
            // Each is put in order again by its own CPU's next pick.
            self.trees.iter_mut().for_each(Tree::clear);
            return self.set_limit();
        }
        let Member { dom, home, .. } = self.cells[i];
        let q = if home == NOWHERE { cpu } else { home as usize };
        self.reorder(dom as usize, q);
    }

    #[inline(always)]
    fn charge_to(&mut self, i: usize, cpu: usize, ns: u64) {
        let clock = &mut self.clocks[cpu];
        clock.ran += ns;
        if self.joint {
            // It alone runs what is in the queues: their clocks go on as one.
            let on = paced(ns, self.all);
            for clock in &mut self.clocks {
                clock.vtime = clock.vtime.wrapping_add(on);
            }
        } else {
            clock.vtime = clock.vtime.wrapping_add(paced(ns, clock.inv));
        }
        let m = &mut self.cells[i];
        let d = &mut self.domains[m.dom as usize];
        #[cfg(any(test, feature = "ktest"))]
        {
            d.charged += ns;
        }
        // Where it counts, whatever CPU it ran on.
        let Some(lane) = d.lanes.get_mut(m.home as usize) else {
            d.lanes[cpu].account.charge(ns);
            return;
        };
        lane.account.charge(ns);
        if lane.heap.is_empty() {
            // Alone, it is the cell that always had work.
            lane.clock += scaled(ns, m.account.inv);
            (m.account.vtime, m.account.owed) = (lane.clock, 0);
        } else {
            self.beside(i, ns);
        }
    }

    /// The cell at `i` ran for `ns` beside queued cells of its domain.
    fn beside(&mut self, i: usize, ns: u64) {
        let m = &mut self.cells[i];
        let account = &mut m.account;
        let lane = &mut self.domains[m.dom as usize].lanes[m.home as usize];
        lane.pass(ns, lane.queued + account.share);
        // No further ahead than this slice, or a nominal one: it ran on
        // because no other could, or because others came as it did.
        let (clock, used) = (lane.clock, scaled(ns, account.inv));
        let most = clock + used.max(account.slice);
        account.vtime = (account.vtime + used).min(most);
        account.leave(clock);
    }

    /// The cell at `i` comes to `cpu`, not from its queue: it starts at its
    /// domain's clock there, or as far from it as it was from its home's.
    /// It is ahead by what it used and has not waited for yet, and behind by
    /// what it was [`owed`](Account::owed) at most: not by the time it was
    /// away.
    #[inline]
    fn move_to(&mut self, i: usize, cpu: usize) {
        let m = &mut self.cells[i];
        let lanes = &self.domains[m.dom as usize].lanes;
        let to = lanes[cpu].clock;
        let from = lanes.get(m.home as usize);
        let from = from.map_or(m.account.vtime, |l| l.clock);
        let vtime = (to + m.account.vtime).saturating_sub(from);
        m.account.vtime = vtime.max(to.saturating_sub(m.account.owed));
        m.home = cpu as u32;
    }

    /// Queues the cell at `i`, known by `key`, on `cpu` with number
    /// `arrival`.
    #[inline(always)]
    fn queue_at(&mut self, i: usize, cpu: usize, key: u32, arrival: u64) {
        let m = &self.cells[i];
        let lane = &mut self.domains[m.dom as usize].lanes[cpu];
        if lane.listed == NOWHERE {
            return self.enlist(i, cpu, key, arrival);
        }
        let share = m.account.share;
        lane.queued = match lane.heap.is_empty() {
            true => share,
            false => lane.queued + share,
        };
        lane.push(Slot {
            finish: m.account.finish(),
            arrival,
            key,
            cell: i as u32,
        });
    }

    /// [`queue_at`](Self::queue_at) for the first cell of a domain on `q`,
    /// which joins those present there.
    #[inline(never)]
    fn enlist(&mut self, i: usize, q: usize, key: u32, arrival: u64) {
        let many = self.clocks[q].present.len() >= self.few;
        if many && !self.joint {
            self.limit = 0;
        }
        let d = self.cells[i].dom;
        let present = &mut self.clocks[q].present;
        let lane = &mut self.domains[d as usize].lanes[q];
        lane.listed = present.len() as u32;
        present.push(d);
        if self.trees[q].on {
            self.trees[q].add(d, lane.account.times());
        }
        self.queue_at(i, q, key, arrival);
    }

    /// Domain `d` may have no cell queued on `q` any more: a tree has none
    /// such, but the one last taken from.
    fn emptied(&mut self, d: usize, q: usize) {
        let (lane, tree) = (&self.domains[d].lanes[q], &self.trees[q]);
        let gone = lane.heap.is_empty() && lane.listed != NOWHERE;
        if gone && tree.on && tree.taken != Some(d as u32) {
            self.unlist(q, lane.listed as usize);
        }
    }

    /// Domain `d` may have other times on `q`.
    fn reorder(&mut self, d: usize, q: usize) {
        let (lane, tree) = (&self.domains[d].lanes[q], &mut self.trees[q]);
        if tree.on && lane.listed != NOWHERE {
            tree.moved(d as u32, lane.account.times());
        }
    }

    /// Puts the domains present on `q` in a tree.
    #[cold]
    fn gather(&mut self, q: usize) {
        self.trees[q].clear();
        self.order.clear();
        let now = self.clocks[q].vtime;
        for at in (0..self.clocks[q].present.len()).rev() {
            let d = self.clocks[q].present[at];
            let lane = &self.domains[d as usize].lanes[q];
            if lane.heap.is_empty() {
                self.unlist(q, at);
                continue;
            }
            let (vtime, finish) = lane.account.times();
            let past = |t: u64| t.wrapping_sub(now) as i64;
            self.order.push((past(vtime), past(finish), d));
        }
        self.trees[q].fill(&mut self.order, now);
    }

    /// Whether the domains present on `q` go in a tree: where they are many,
    /// from the next pick there, and until half of them are left.
    #[inline]
    fn many(&self, q: usize) -> bool {
        self.trees[q].on || self.clocks[q].present.len() > self.few
    }

    /// No slice so far is longer, and no CPU has many domains.
    fn set_limit(&mut self) {
        let many = !self.joint && (0..self.clocks.len()).any(|q| self.many(q));
        self.limit = if many { 0 } else { self.longest };
    }

    /// Takes the first entry of queue `q` no cell is known for.
    #[cold]
    fn stray(&mut self, q: usize) -> u64 {
        self.clocks[q].strays.remove(0).0
    }

    /// The place of the cell known by `key`, the one last picked for
    /// `cpu` without a search.
    #[inline]
    fn cell_of(&self, cpu: usize, key: u32) -> Option<usize> {
        match self.clocks[cpu].last.map(|i| i as usize) {
            // Another may have its place. The bound holds always: with it
            // here, the callers need no other.
            Some(i) if self.cells.places.get(i).is_some_and(|m| m.key == key) => Some(i),
            _ => self.cell_at(key),
        }
    }

    /// The place of the cell known by `key`.
    fn cell_at(&self, key: u32) -> Option<usize> {
        self.cells.at(key)
    }

    fn cell(&self, key: u32) -> Option<&Member> {
        self.cell_at(key).map(|i| &self.cells[i])
    }

    fn cap(&self, node: u32) -> Option<&Cap> {
        let at = self.caps.binary_search_by_key(&node, |c| c.node).ok()?;
        Some(&self.caps[at])
    }

    /// The place of `domain`, added with the default weight if new.
    fn domain_at(&mut self, domain: u32) -> usize {
        self.domains.at(domain).unwrap_or_else(|| {
            let mut lanes = self.spare.pop().unwrap_or_default();
            lanes.resize_with(self.clocks.len(), Lane::default);
            self.domains.add(domain, Dom::new(domain, lanes))
        })
    }
}

#[cfg(test)]
mod fair_shares {
    use super::*;
    use crate::{SLICE_NS, Scheduler, tests::LOOKS};
    use alloc::collections::{BTreeMap, BTreeSet};
    use proptest::prelude::*;

    /// Runs `slices` slices on CPU 0 from `now` (each `len(key)` long; when
    /// nothing is runnable, time jumps to the next wake-up) and returns the
    /// CPU time each key got.
    fn run(
        s: &mut Scheduler<u32, Fair>,
        slices: usize,
        now: &mut u64,
        len: impl Fn(u32) -> u64,
    ) -> BTreeMap<u32, u64> {
        let mut got = BTreeMap::new();
        for _ in 0..slices {
            let Some(key) = s.next(0, *now) else {
                *now = s.next_wake().expect("nothing runnable nor asleep");
                continue;
            };
            let ns = len(key);
            *now += ns;
            s.charge(0, key, ns, *now);
            *got.entry(key).or_insert(0) += ns;
            s.requeue(0, key);
        }
        got
    }

    /// Domain `d`'s cells are keys `d * 100 + c`, sharing it equally.
    fn domains(s: &mut Scheduler<u32, Fair>, weights: &[u32], cells: &[u32]) {
        for (d, (&w, &n)) in weights.iter().zip(cells).enumerate() {
            let d = d as u32;
            s.shares().set_domain(d, w);
            for c in 0..n {
                s.shares()
                    .set_cell(d * 100 + c, d, WHOLE / u64::from(n), Vec::new());
                s.place(d * 100 + c);
            }
        }
    }

    fn per_domain(got: &BTreeMap<u32, u64>, domains: usize) -> Vec<u64> {
        let mut slices = alloc::vec![0; domains];
        for (&key, &ns) in got {
            slices[key as usize / 100] += ns / SLICE_NS;
        }
        slices
    }

    /// Whether every domain's slices are within `bound` slices of its
    /// weight's part of `total`.
    fn within(slices: &[u64], weights: &[u32], total: u64, bound: u64) -> bool {
        let sum: u64 = weights.iter().map(|&w| u64::from(w)).sum();
        slices
            .iter()
            .zip(weights)
            .all(|(&n, &w)| (n * sum).abs_diff(total * u64::from(w)) <= bound * sum)
    }

    fn within_one_slice(slices: &[u64], weights: &[u32], total: u64) -> bool {
        within(slices, weights, total, 1)
    }

    /// Busy domains of `weights`, one cell each, run slices of lengths
    /// `lens`, each charged as it lasted, with one CPU stepping through
    /// the queues of `cpus` (as `Host::step` does): after every slice,
    /// each domain's CPU time is within two ticks of its weight's part of
    /// the total, plus what the last slice of each domain ran past two
    /// ticks (design D2 of `long-slices`), or within the longest slice yet
    /// if none was longer; and it is what [`Fair::domain_charged_ns`]
    /// reads.
    fn stretched(cpus: usize, weights: &[u32], lens: &[u64]) -> Result<(), TestCaseError> {
        let mut s = Scheduler::fair(cpus);
        domains(&mut s, weights, &alloc::vec![1; weights.len()]);
        let sum: u128 = weights.iter().map(|&w| u128::from(w)).sum();
        let mut used = alloc::vec![0u64; weights.len()];
        let mut past = alloc::vec![0u64; weights.len()];
        let (mut total, mut longest) = (0u128, 0);
        for &ns in lens {
            let key = s.next_oldest(0).expect("all busy");
            s.charge(0, key, ns, 0);
            s.requeue(0, key);
            let d = key as usize / 100;
            used[d] += ns;
            prop_assert_eq!(s.shares().domain_charged_ns(d as u32), Some(used[d]));
            total += u128::from(ns);
            longest = ns.min(rounded(TWO_TICKS_NS)).max(longest);
            past[d] = ns.saturating_sub(rounded(TWO_TICKS_NS));
            let bound = u128::from(longest + past.iter().sum::<u64>());
            for (&got, &w) in used.iter().zip(weights) {
                let off = (u128::from(got) * sum).abs_diff(total * u128::from(w));
                prop_assert!(
                    off <= bound * sum,
                    "weight {} off by {} ns of {}: {:?}, last past two ticks {:?}",
                    w,
                    off / sum,
                    bound,
                    used,
                    past
                );
            }
        }
        Ok(())
    }

    /// The same with work of the kernel, `works` as (domain, ns), one each
    /// ten slices (design D1 of `count-answers`): after every slice each
    /// domain's CPU time, slices and work, is within the longest slice and
    /// all the work so far of its weight's part. Once the others had time to
    /// catch up, within the longest slice alone, however long the work was.
    fn worked(
        cpus: usize,
        weights: &[u32],
        works: &[(usize, u64)],
        lens: &[u64],
    ) -> Result<(), TestCaseError> {
        let mut s = Scheduler::fair(cpus);
        domains(&mut s, weights, &alloc::vec![1; weights.len()]);
        let sum: u128 = weights.iter().map(|&w| u128::from(w)).sum();
        let mut used = alloc::vec![0u64; weights.len()];
        let (mut total, mut longest, mut work) = (0u128, 0u128, 0u128);
        let mut works = works.iter();
        // The CPU time the domains catch up in, and what they do after it.
        let (mut due, mut after) = (0u128, 0);
        for (n, &ns) in lens.iter().cycle().enumerate() {
            if n % 10 == 9
                && let Some(&(d, ns)) = works.next()
            {
                let d = d % weights.len();
                s.charge_work(0, d as u32 * 100, ns, 0);
                used[d] += ns;
                (total, work) = (total + u128::from(ns), work + u128::from(ns));
                due = due.max(total) + u128::from(ns) * sum / u128::from(weights[d]);
            }
            let key = s.next_oldest(0).expect("all busy");
            s.charge(0, key, ns, 0);
            s.requeue(0, key);
            let d = key as usize / 100;
            used[d] += ns;
            prop_assert_eq!(s.shares().domain_charged_ns(d as u32), Some(used[d]));
            total += u128::from(ns);
            longest = longest.max(u128::from(ns));
            let caught_up = works.len() == 0 && total > due;
            after += usize::from(caught_up);
            let bound = longest + if caught_up { 0 } else { work };
            for (&got, &w) in used.iter().zip(weights) {
                let off = (u128::from(got) * sum).abs_diff(total * u128::from(w));
                prop_assert!(
                    off <= bound * sum,
                    "weight {} off by {} ns of {}, caught up: {}, {:?}",
                    w,
                    off / sum,
                    bound,
                    caught_up,
                    used
                );
            }
            if after == 200 {
                break;
            }
        }
        Ok(())
    }

    /// Slice lengths for [`stretched`]: any up to 20 nominal slices, or
    /// short ones, so that a slice longer than every one before it comes
    /// after many shorter ones.
    fn lens() -> impl Strategy<Value = Vec<u64>> {
        let len = prop_oneof![1..=20 * SLICE_NS, 1..=SLICE_NS / 50];
        proptest::collection::vec(len, 1..300)
    }

    #[test]
    fn many_cells_do_not_buy_cpu() {
        let mut s = Scheduler::fair(1);
        domains(&mut s, &[100, 100], &[16, 1]);
        let got = run(&mut s, 200, &mut 0, |_| SLICE_NS);
        assert_eq!(per_domain(&got, 2), [100, 100]);
    }

    /// A tree of cells, by key.
    #[derive(Debug, Clone, Default)]
    struct Nodes(BTreeMap<u32, Node>);

    impl Nodes {
        fn of(nodes: impl IntoIterator<Item = (u32, Option<u32>, u32)>) -> Self {
            let mut tree = Self::default();
            for (key, parent, weight) in nodes {
                tree.set(key, parent, weight, None);
            }
            tree
        }

        /// Adds or changes a cell; its parent is there.
        fn set(&mut self, key: u32, parent: Option<u32>, weight: u32, cap_ns: Option<u64>) {
            let node = Node {
                key,
                parent,
                domain: parent.map_or(key, |p| self.0[&p].domain),
                weight,
                cap_ns,
            };
            self.0.insert(key, node);
        }

        fn below(&self, top: u32) -> Vec<u32> {
            Forest::below(self, top).map(|n| n.key).collect()
        }

        fn all(&self) -> impl Iterator<Item = Node> + Clone {
            self.0.values().copied()
        }

        /// The scheduler learns all of it.
        fn tell_all(&self, f: &mut Fair) {
            let lists = &mut (self.all().map(|_| Vec::with_capacity(DEPTH))).collect();
            f.room_below(
                &mut Room {
                    take: true,
                    ..Room::default()
                },
                self.0.keys().copied(),
                DEPTH,
            );
            f.tell_all(self.all(), |key| self.0.contains_key(&key), lists, 0);
        }

        /// The share of each cell, by key.
        fn shares(&self) -> Vec<u64> {
            let mut f = Fair::new(1);
            self.tell_all(&mut f);
            f.cells.iter().map(|m| m.account.share).collect()
        }
    }

    impl Forest for Nodes {
        fn node(&self, key: u32) -> Option<Node> {
            self.0.get(&key).copied()
        }

        fn after(&self, top: u32, at: u32) -> Option<u32> {
            let child = |p: u32, after: u32| {
                let mut after = self.0.range(after..);
                after.find(|n| n.1.parent == Some(p)).map(|n| *n.0)
            };
            if let Some(first) = child(at, 0) {
                return Some(first);
            }
            let mut at = at;
            while at != top {
                let parent = self.0[&at].parent?;
                if let Some(next) = child(parent, at + 1) {
                    return Some(next);
                }
                at = parent;
            }
            None
        }
    }

    /// A change of a tree, each number standing for one of its cells.
    #[derive(Debug, Clone)]
    enum Turn {
        /// Cells come: below a cell or as roots, with a weight and a cap.
        Come(Option<usize>, u32, Option<u64>, u32),
        /// A cell ends; those of its children whose bit is set are kept, as
        /// roots or below another cell, with a weight each and maybe a cap;
        /// told at once or by parts.
        End(usize, u32, Option<usize>, (u32, Option<u64>), bool),
        /// The same, and the scheduler learns the whole tree later: with
        /// those that ended taken from it first, or not.
        EndUntold(usize, u32, bool),
        /// A cell moves with all below it, below another or as a root, which
        /// may take of its old root's weight.
        Move(usize, Option<usize>, Option<u32>),
        /// A cell is suspended and resumed as another.
        Resume(usize),
        /// CPUs run so many slices.
        Run(u32),
    }

    fn turns() -> impl Strategy<Value = Vec<Turn>> {
        let cell = || any::<usize>();
        let to = || proptest::option::weighted(0.8, any::<usize>());
        let weight = || prop_oneof![Just(100), 1..=10_000u32];
        let cap = || proptest::option::weighted(0.2, 1..=3 * PERIOD_NS);
        let turn = prop_oneof![
            4 => (to(), weight(), cap(), 1..4u32).prop_map(|(p, w, c, n)| Turn::Come(p, w, c, n)),
            3 => (cell(), any::<u32>(), to(), (weight(), cap()), any::<bool>())
                .prop_map(|(c, k, to, own, parts)| Turn::End(c, k, to, own, parts)),
            1 => (cell(), any::<u32>(), any::<bool>())
                .prop_map(|(c, k, first)| Turn::EndUntold(c, k, first)),
            2 => (cell(), to(), proptest::option::of(weight()))
                .prop_map(|(c, to, w)| Turn::Move(c, to, w)),
            1 => cell().prop_map(Turn::Resume),
            2 => (1..12u32).prop_map(Turn::Run),
        ];
        proptest::collection::vec(turn, 1..40)
    }

    /// A tree and the scheduler, told each change of it alone.
    struct Kept {
        tree: Nodes,
        s: Scheduler<u32, Fair>,
        next: u32,
        now: u64,
    }

    impl Kept {
        fn key(&self, at: usize) -> Option<u32> {
            let n = self.tree.0.len().max(1);
            self.tree.0.keys().nth(at % n).copied()
        }

        fn depth(&self, key: u32) -> usize {
            let up = |key: &u32| self.tree.0[key].parent;
            core::iter::successors(Some(key), up).count()
        }

        fn fits(&self, top: Option<u32>, under: u32) -> bool {
            let height = top.map_or(1, |top| {
                let below = self.tree.below(top);
                let deepest = below.iter().map(|&c| self.depth(c)).max();
                deepest.unwrap_or(0) + 1 - self.depth(top)
            });
            self.depth(under) + height <= DEPTH
        }

        /// Moves `top` in the tree, with all below it.
        fn put(&mut self, top: u32, parent: Option<u32>, weight: u32, cap: Option<u64>) {
            for key in self.tree.below(top) {
                let n = self.tree.0[&key];
                match key == top {
                    true => self.tree.set(key, parent, weight, cap),
                    false => self.tree.set(key, n.parent, n.weight, n.cap_ns),
                }
            }
        }

        /// The memory a change of the cells below `tops` needs, and no more
        /// while the scheduler is told `told`.
        fn tell(&mut self, tops: &[u32], new: u32, told: &[Told]) {
            let below: Vec<Node> = (tops.iter())
                .flat_map(|&top| Forest::below(&self.tree, top))
                .collect();
            let caps = below.iter().filter(|n| n.cap_ns.is_some()).count();
            let f = self.s.shares();
            let caps = f.caps() + caps;
            let cells = |d: u32| self.tree.all().filter(|n| n.domain == d).count();
            let domains: BTreeSet<u32> = below.iter().map(|n| n.domain).collect();
            let domains: Vec<_> = domains.into_iter().map(|d| (d, cells(d))).collect();
            let room = &mut Room {
                take: true,
                ..Room::default()
            };
            let cells = f.len() + new as usize;
            f.room(room, (cells, caps), domains.into_iter(), (0, 0));
            f.room_below(room, below.iter().map(|n| n.key), caps);
            let mut lists = (0..new).map(|_| Vec::with_capacity(caps.min(DEPTH)));
            let lists = &mut lists.by_ref().collect();
            f.tell(&self.tree, told.iter().copied(), lists, self.now);
        }

        /// `top` ends: its children in `kept` go to `to`, all else below it
        /// ends too. Returns those kept and those that end.
        fn end(&mut self, top: u32, kept: u32) -> (Vec<u32>, Vec<u32>) {
            let mut bit = 0;
            let children = self.tree.below(top).into_iter().filter(|c| {
                self.tree.0[c].parent == Some(top) && {
                    bit += 1;
                    kept >> (bit % 32) & 1 == 1
                }
            });
            let children: Vec<u32> = children.collect();
            let stay: BTreeSet<u32> = (children.iter())
                .flat_map(|&c| self.tree.below(c))
                .collect();
            let gone = self.tree.below(top).into_iter();
            let gone: Vec<u32> = gone.filter(|c| !stay.contains(c)).collect();
            for &key in &gone {
                self.s.remove(key);
            }
            (children, gone)
        }

        /// As a walk tells of an end: those kept stand still while others
        /// run, and each is told alone.
        fn end_by_parts(&mut self, kept: &[u32], gone: &[u32], told: &[Told]) {
            let now = self.now;
            let below = |t: &Self, top| t.tree.below(top).into_iter().collect::<Vec<u32>>();
            let still: Vec<u32> = kept.iter().flat_map(|&top| below(self, top)).collect();
            for key in still {
                self.s.remove(key);
            }
            let f = self.s.shares();
            kept.iter().for_each(|&top| f.unlink(top));
            let (weighs, left) = told
                .iter()
                .filter(|t| !matches!(t, Told::Placed(_)))
                .partition::<Vec<Told>, _>(|t| matches!(t, Told::Weighs(_)));
            f.tell(&self.tree, weighs.into_iter(), &mut Vec::new(), now);
            self.s.unhold();
            self.runs(2);
            for &top in kept {
                let domain = self.tree.0[&top].domain;
                let cells = self.tree.all().filter(|n| n.domain == domain).count();
                let room = &mut Room {
                    take: true,
                    ..Room::default()
                };
                let keys = below(self, top);
                let f = self.s.shares();
                let caps = f.caps() + 1;
                f.room(room, (f.len(), caps), [(domain, cells)].into_iter(), (0, 0));
                f.room_below(room, keys.into_iter(), caps);
                f.moved(&self.tree, top, now);
                for key in below(self, top).into_iter().filter(|&k| k != top) {
                    self.s.shares().moved(&self.tree, key, now);
                    self.s.unhold();
                    self.runs(1);
                }
                below(self, top).iter().for_each(|&k| _ = self.s.place(k));
            }
            let f = self.s.shares();
            gone.iter().for_each(|&k| f.gone(k));
            f.tell(&self.tree, left.into_iter(), &mut Vec::new(), now);
            self.s.unhold();
        }

        fn turn(&mut self, turn: &Turn) {
            match *turn {
                Turn::Come(to, weight, cap, n) => {
                    let to = to.and_then(|at| self.key(at));
                    let to = to.filter(|&to| self.fits(None, to));
                    let keys: Vec<u32> = (self.next..self.next + n).collect();
                    self.next += n;
                    for &key in &keys {
                        self.tree.set(key, to, weight, cap);
                    }
                    let told: Vec<Told> = keys.iter().map(|&k| Told::Placed(k)).collect();
                    self.tell(&keys, n, &told);
                    keys.iter().for_each(|&key| _ = self.s.place(key));
                }
                Turn::End(at, kept, to, (weight, cap), parts) => {
                    let Some(top) = self.key(at) else { return };
                    let parent = self.tree.0[&top].parent;
                    let up = |key: &u32| self.tree.0[key].parent;
                    let root = core::iter::successors(Some(top), up)
                        .last()
                        .expect("itself");
                    let (kept, gone) = self.end(top, kept);
                    // Below an ancestor, or a root of its own.
                    let to = to.and(parent);
                    for &k in &kept {
                        let cap = cap.or(self.tree.0[&k].cap_ns);
                        self.put(k, to, weight, cap);
                    }
                    gone.iter().for_each(|k| _ = self.tree.0.remove(k));
                    let mut told: Vec<Told> = kept.iter().map(|&k| Told::Placed(k)).collect();
                    told.extend(parent.map(Told::Left));
                    if parent.is_some() && to.is_none() && !kept.is_empty() {
                        let n = self.tree.0.get_mut(&root).expect("the root stays");
                        n.weight = n.weight / 2 + 1; // it gave them some
                        told.push(Told::Weighs(root));
                    }
                    if parts {
                        return self.end_by_parts(&kept, &gone, &told);
                    }
                    self.s.shares().unlink(top);
                    self.tell(&kept, 0, &told);
                    gone.iter().for_each(|&k| self.s.shares().gone(k));
                }
                Turn::EndUntold(at, kept, first) => {
                    let Some(top) = self.key(at) else { return };
                    let (kept, gone) = self.end(top, kept);
                    for k in kept {
                        let n = self.tree.0[&k];
                        self.put(k, None, n.weight, n.cap_ns);
                    }
                    gone.iter().for_each(|k| _ = self.tree.0.remove(k));
                    if first {
                        let there = |key| self.tree.0.contains_key(&key);
                        self.s.shares().keep(self.tree.all(), there);
                    }
                    self.runs(3);
                    self.tree.tell_all(self.s.shares());
                }
                Turn::Move(at, to, weight) => {
                    let Some(top) = self.key(at) else { return };
                    let to = to.and_then(|at| self.key(at));
                    if to.is_some_and(|to| {
                        self.tree.below(top).contains(&to) || !self.fits(Some(top), to)
                    }) {
                        return;
                    }
                    let n = self.tree.0[&top];
                    self.put(top, to, weight.unwrap_or(n.weight), n.cap_ns);
                    let mut told = alloc::vec![Told::Placed(top)];
                    told.extend(n.parent.map(Told::Left));
                    self.tell(&[top], 0, &told);
                }
                Turn::Resume(at) => {
                    let Some(old) = self.key(at) else { return };
                    self.s.remove(old);
                    let new = self.next;
                    self.next += 1;
                    let n = self.tree.0.remove(&old).expect("there");
                    self.tree.0.insert(new, Node { key: new, ..n });
                    for n in self.tree.0.values_mut() {
                        if n.parent == Some(old) {
                            n.parent = Some(new);
                        }
                    }
                    self.s.shares().rekey(&self.tree, old, new);
                    self.s.place(new);
                }
                Turn::Run(slices) => self.runs(slices),
            }
            self.s.unhold();
        }

        /// Both CPUs run, one ahead of the other.
        fn runs(&mut self, slices: u32) {
            for i in 0..slices {
                let cpu = (i % 2) as usize;
                self.now += SLICE_NS / 2;
                if let Some(key) = self.s.next(cpu, self.now) {
                    self.s.charge(cpu, key, SLICE_NS, self.now);
                    self.s.requeue(cpu, key);
                }
            }
        }
    }

    proptest! {
        /// The scheduler, told only what each change of the tree changed,
        /// keeps after every one what the whole tree gives: each cell's
        /// domain, share and capped nodes, each domain's weight and each cap.
        #[test]
        fn shares_follow_what_changed(turns in turns()) {
            let mut t = Kept {
                tree: Nodes::default(),
                s: Scheduler::fair(2),
                next: 1,
                now: 0,
            };
            for turn in &turns {
                t.turn(turn);
                prop_assert_eq!(t.s.shares().check(&t.tree.all()), Ok(()), "{:?}", turn);
                let domains = t.s.shares().domains.iter().map(|d| d.id);
                let there: BTreeSet<u32> = t.tree.all().map(|n| n.domain).collect();
                prop_assert_eq!(domains.collect::<Vec<_>>(), Vec::from_iter(there));
            }
        }
    }

    /// A cell that ended counts in nobody's share when the scheduler learns
    /// the tree without having been told of it.
    #[test]
    fn a_tree_learnt_whole_leaves_out_what_ended() {
        let mut tree = Nodes::of([
            (1, None, 100),
            (2, Some(1), 100),
            (3, Some(2), 100),
            (4, Some(2), 100),
        ]);
        let mut f = Fair::new(1);
        tree.tell_all(&mut f);
        tree.0.remove(&4);
        tree.tell_all(&mut f);
        assert_eq!(f.check(&tree.all()), Ok(()));
    }

    #[test]
    fn flattened_shares_split_each_part_by_weight() {
        // 0 (100) has children 1 (100, capped) and 2 (200); 1 has child 3
        // (100, capped); 4 is another domain's root.
        let mut tree = Nodes::default();
        tree.set(0, None, 100, None);
        tree.set(1, Some(0), 100, Some(5));
        tree.set(2, Some(0), 200, None);
        tree.set(3, Some(1), 100, Some(7));
        tree.set(4, None, 1, None);
        assert_eq!(
            tree.shares(),
            [100, 50, 200, 50, 1].map(|n| n * UNIT),
            "a quarter for 0 and for 1's subtree, half for 2"
        );
        let mut f = Fair::new(1);
        tree.tell_all(&mut f);
        assert_eq!(f.cell(3).unwrap().capped, [3, 1], "nearest first");
        assert!(f.cell(2).unwrap().capped.is_empty());
    }

    /// Once the room for them is taken, no number of cells in one queue,
    /// asleep or in a new domain needs more.
    #[test]
    fn room_taken_holds_every_cell() {
        let mut s = Scheduler::fair(2);
        domains(&mut s, &[100, 100], &[1, 1]);
        let walk = |s: &mut Scheduler<u32, Fair>, take| {
            let mut room = Room {
                take,
                ..Room::default()
            };
            for table in 0.. {
                if !s.room(&mut room, table, 100) {
                    break;
                }
            }
            let known = [(0, 40), (1, 1)].into_iter();
            s.shares().room(&mut room, (100, 3), known, (2, 30));
            assert!(!room.short);
            room.bytes
        };
        let bytes = walk(&mut s, false);
        assert!(bytes > 0 && s.room_for() < 100, "measured, not taken");
        assert_eq!(walk(&mut s, false), bytes);
        walk(&mut s, true);
        assert!(s.room_for() >= 100);
        assert_eq!(walk(&mut s, false), 0, "nothing more to take");
    }

    #[test]
    fn one_cpu_stepping_through_every_queue_shares_by_weight() {
        let mut s = Scheduler::fair(2);
        domains(&mut s, &[300, 100], &[1, 1]);
        assert_eq!(s.runnable(), 2);
        let mut slices = [0; 2];
        for _ in 0..400 {
            let key = s.next_oldest(0).unwrap();
            s.charge(0, key, SLICE_NS, 0);
            slices[key as usize / 100] += 1;
            s.requeue(0, key);
        }
        assert!(within_one_slice(&slices, &[300, 100], 400), "{slices:?}");
    }

    #[test]
    fn equal_shares_are_round_robin() {
        let mut s = Scheduler::fair(1);
        s.shares().set_domain(0, DEFAULT_WEIGHT);
        for key in [1, 2, 3] {
            s.shares().set_cell(key, 0, WHOLE / 3, Vec::new());
            s.place(key);
        }
        let order: Vec<u32> = (0..6)
            .map(|_| {
                let k = s.next(0, 0).unwrap();
                s.charge(0, k, SLICE_NS, 0);
                s.requeue(0, k);
                k
            })
            .collect();
        assert_eq!(order, [1, 2, 3, 1, 2, 3]);
    }

    /// An entry taken to run before its turn is not picked again: the
    /// others still run, and it does once it is queued again.
    #[test]
    fn a_taken_entry_leaves_the_others_their_turns() {
        for cpus in [1, 2] {
            let mut s = Scheduler::fair(cpus);
            domains(&mut s, &[100, 100], &[1, 1]);
            assert_eq!(s.take(0), Some(0));
            assert_eq!(s.next_oldest(0), Some(100), "{cpus} CPUs");
            assert_eq!(s.next_oldest(0), None);
            s.requeue(0, 0);
            assert_eq!(s.next_oldest(0), Some(0));
        }
    }

    #[test]
    fn a_switchable_scheduler_is_round_robin_until_a_fair_is_put_in() {
        let mut s = Scheduler::switchable(1);
        for key in [1, 2, 101] {
            s.place(key);
        }
        let turns = |s: &mut Scheduler<u32, Option<Fair>>, n| -> Vec<u32> {
            (0..n)
                .map(|_| {
                    let k = s.next(0, 0).unwrap();
                    s.requeue_charged(0, k, || (SLICE_NS, 0));
                    k
                })
                .collect()
        };
        assert_eq!(turns(&mut s, 6), [1, 2, 101, 1, 2, 101], "round robin");
        // Domain 0 holds cells 1 and 2, domain 1 cell 101: by weight, 101
        // runs every other slice.
        s.set_shares(Some(Fair::new(1)));
        let fair = s.shares().as_mut().unwrap();
        for (key, domain, share) in [(1, 0, WHOLE / 2), (2, 0, WHOLE / 2), (101, 1, WHOLE)] {
            fair.set_domain(domain, DEFAULT_WEIGHT);
            fair.set_cell(key, domain, share, Vec::new());
        }
        let got = turns(&mut s, 40);
        let other = got.iter().filter(|&&k| k == 101).count();
        assert_eq!(other, 20, "{got:?}");
        s.set_shares(None);
        let got = turns(&mut s, 30);
        assert_eq!(got.iter().filter(|&&k| k == 101).count(), 10, "{got:?}");
    }

    /// The next `n` slices of the one CPU, by who ran them.
    fn slices(s: &mut Scheduler<u32, Fair>, n: usize) -> Vec<u32> {
        let slice = |_| {
            let key = s.next(0, 0).expect("runnable");
            s.requeue_charged(0, key, || (SLICE_NS, 0));
            key
        };
        (0..n).map(slice).collect()
    }

    /// Design D1 of `count-answers`: a domain pays in full for work the
    /// kernel did for a cell of it.
    #[test]
    fn work_of_the_kernel_is_paid_in_full() {
        let mut s = Scheduler::fair(1);
        for d in [1, 2] {
            s.shares().set_domain(d, DEFAULT_WEIGHT);
            s.shares().set_cell(d, d, WHOLE, Vec::new());
            s.place(d);
        }
        slices(&mut s, 2);
        s.charge_work(0, 2, 20 * SLICE_NS, 0);
        let got = slices(&mut s, 60);
        let ran = got.iter().filter(|&&k| k == 2).count();
        assert!((19..=21).contains(&ran), "20 of 60, not {ran}: {got:?}");
    }

    /// The same design: work done for a cell counts in full and is not a
    /// slice. After a long one for domain 3, while its cell waits, runs or
    /// sleeps, a domain of weight 100 beside one of 1000 goes on getting one
    /// slice in eleven, and waits for it no more than two rounds.
    #[test]
    fn work_done_for_a_cell_is_not_a_slice() {
        const WORK: u64 = 1000 * SLICE_NS;
        for when in ["waits", "runs", "sleeps"] {
            let mut s = Scheduler::fair(1);
            for (d, weight) in [(1, 100), (2, 1000), (3, 100)] {
                s.shares().set_domain(d, weight);
                s.shares().set_cell(d, d, WHOLE, Vec::new());
                s.place(d);
            }
            slices(&mut s, 30);
            match when {
                "waits" => s.charge_work(0, 3, WORK, 0),
                "runs" => loop {
                    let key = s.next(0, 0).expect("runnable");
                    if key == 3 {
                        s.charge_work(0, 3, WORK, 0);
                    }
                    s.requeue_charged(0, key, || (SLICE_NS, 0));
                    if key == 3 {
                        break;
                    }
                },
                _ => {
                    s.remove(3).expect("in a queue");
                    s.charge_work(0, 3, WORK, 0);
                    s.place(3);
                }
            }
            let got = slices(&mut s, 1100);
            let ran = got.iter().filter(|&&k| k == 1).count();
            assert!((98..=102).contains(&ran), "{when}: 100 of 1100, not {ran}");
            let wait = got.split(|&k| k == 1).map(<[u32]>::len).max();
            assert!(wait <= Some(22), "{when}: {wait:?} slices");
        }
    }

    /// Design D1 of `long-slices`: time past two ticks counts in full and is
    /// not a slice. After slices of 470 ms, one or five, of a light domain or
    /// a heavy one, a light domain waits no more than two rounds for its next
    /// slice, and the one that ran them no longer than they are worth.
    #[test]
    fn time_past_two_ticks_is_not_a_slice() {
        const LONG: u64 = 47 * SLICE_NS;
        // Domain 1 waits, unless it is the one that ran long: then 3 does.
        for (weights, who, waits) in [
            ([100, 1000, 100], 3, 1),
            ([100, 1000, 100], 1, 3),
            ([100, 1000, 1000], 2, 1),
            ([100, 1000, 1000], 3, 1),
        ] {
            for times in [1, 5] {
                let name = alloc::format!("{weights:?}: {times} of {who}");
                let mut s = Scheduler::fair(1);
                for (d, weight) in (1..).zip(weights) {
                    s.shares().set_domain(d, weight);
                    s.shares().set_cell(d, d, WHOLE, Vec::new());
                    s.place(d);
                }
                slices(&mut s, 30);
                let mut left = times;
                while left > 0 {
                    let key = s.next(0, 0).expect("runnable");
                    let long = key == who;
                    left -= u32::from(long);
                    s.requeue_charged(0, key, || (if long { LONG } else { SLICE_NS }, 0));
                }
                let got = slices(&mut s, 3000);
                let wait = |d| got.split(|&k| k == d).map(<[u32]>::len).max();
                let round = weights.iter().sum::<u32>() as usize / 100;
                assert!(wait(waits) <= Some(2 * round), "{name}: {:?}", wait(waits));
                let own = weights[who as usize - 1] as usize / 100;
                let paid = 47 * round / own + 2 * round;
                assert!(wait(who) <= Some(paid), "{name}: {:?}", wait(who));
            }
        }
    }

    /// The same design: a slice of two ticks, and what one reads for it
    /// rounded up, is one whole; past that only two ticks count as one. The
    /// domain's time and a cap count all of it.
    #[test]
    fn a_slice_is_two_ticks_at_most() {
        let two = rounded(2 * SLICE_NS);
        for (ns, counted) in [
            (SLICE_NS, rounded(SLICE_NS)),
            (2 * SLICE_NS - 1, two),
            (2 * SLICE_NS, two),
            (two, two),
            (two + 1, two),
            (47 * SLICE_NS, two),
        ] {
            let s = &mut owing(PERIOD_NS / 100, ns, 5 * PERIOD_NS);
            assert_eq!(s.shares().counted_slice_ns(), counted, "{ns}");
            assert_eq!(s.shares().domain_charged_ns(0), Some(ns));
            let from = (5 * PERIOD_NS - ns) / PERIOD_NS;
            let paid = PERIOD_NS * (from + ns / (PERIOD_NS / 100));
            assert_eq!(s.next_wake(), Some(paid), "{ns}: its cap counts it");
        }
    }

    #[test]
    fn requeue_charged_holds_a_subtree_past_its_cap() {
        let mut s = Scheduler::switchable(1);
        s.set_shares(Some(Fair::new(1)));
        let fair = s.shares().as_mut().unwrap();
        fair.set_domain(0, DEFAULT_WEIGHT);
        fair.set_cap(7, Some(SLICE_NS), 0);
        fair.set_cell(1, 0, WHOLE, alloc::vec![7]);
        s.place(1);
        let k = s.next(0, 0).unwrap();
        let mut asked = false;
        s.requeue_charged(0, k, || {
            asked = true;
            (SLICE_NS, SLICE_NS)
        });
        assert!(asked, "the slice is asked while sharing by weight");
        assert_eq!(s.runnable(), 0, "held until the period ends");
        assert_eq!(s.next_wake(), Some(PERIOD_NS));
        assert_eq!(s.next(0, PERIOD_NS), Some(1), "back at the next period");
        s.set_shares(None);
        s.requeue_charged(0, 1, || unreachable!("not asked while round robin"));
        assert_eq!(s.runnable(), 1);
    }

    /// A cell out from under a stopped cap, moved or left by its end, runs
    /// at once; one still under it does not.
    #[test]
    fn a_stop_ends_for_who_leaves_it() {
        let owes = || {
            let mut s = owing(PERIOD_NS / 10, PERIOD_NS, PERIOD_NS);
            s.shares().set_cell(2, 0, WHOLE, alloc::vec![7]);
            s.place(2);
            assert_eq!(s.runnable(), 0, "both held");
            s
        };
        let mut s = owes();
        s.shares().set_cell(2, 0, WHOLE, Vec::new());
        s.unhold();
        assert_eq!(s.next(0, PERIOD_NS), Some(2));
        assert_eq!(s.next(0, PERIOD_NS), None);
        let mut s = owes();
        s.shares().set_cell(2, 0, WHOLE, Vec::new());
        s.remove(1);
        s.shares().retain(|id| id == 2);
        s.unhold();
        assert_eq!(s.next(0, PERIOD_NS), Some(2));
        let mut s = owes();
        s.shares().uncap();
        s.unhold();
        assert_eq!(s.runnable(), 2, "no caps left");
    }

    /// One cell under cap 7 of `budget`, which just ran for `ns` up to `now`.
    fn owing(budget: u64, ns: u64, now: u64) -> Scheduler<u32, Fair> {
        let mut s = Scheduler::fair(1);
        s.shares().set_domain(0, DEFAULT_WEIGHT);
        s.shares().set_cap(7, Some(budget), 0);
        s.shares().set_cell(1, 0, WHOLE, alloc::vec![7]);
        s.place(1);
        let key = s.next(0, now - ns).expect("runnable");
        s.requeue_charged(0, key, || (ns, now));
        s
    }

    /// Design D1 and D5 of `owe-cap-overrun`, at both ends: the smallest cap
    /// (0.001 of a CPU) after a slice of a hundred years stops for the time
    /// the slice was worth, and a cap larger than the slice for none.
    #[test]
    fn a_stop_lasts_what_the_overrun_is_worth() {
        let least = PERIOD_NS / 1000;
        let s = owing(least, 100 * PERIOD_NS, 100 * PERIOD_NS);
        // The hundred periods it spanned paid a hundred budgets.
        assert_eq!(s.next_wake(), Some((100 + 99_900) * PERIOD_NS));
        let century = 100 * 365 * 86_400 * 1_000_000_000;
        let s = owing(least, century, century);
        // A hundred thousand years: past the clock's end, without wrapping.
        assert_eq!(s.next_wake(), Some(u64::MAX));
        let s = owing(u64::MAX, century, century);
        assert_eq!(s.runnable(), 1, "never stopped");
    }

    /// Every cap stopped, left by its cells and changed at once: the ends
    /// that come sooner are at most one a cap, so what `room` took for them
    /// is enough (they are noted with the scheduler's lock held).
    #[test]
    fn a_change_of_every_cap_notes_one_end_each() {
        const CAPS: u32 = 8;
        for change in [Some(PERIOD_NS / 4), None] {
            let mut s = Scheduler::<u32, Fair>::fair(1);
            for node in 0..CAPS {
                s.shares().set_domain(node, 100);
                s.shares().set_cap(node, Some(PERIOD_NS / 100), 0);
                for key in [100 + node, 200 + node] {
                    s.shares().set_cell(key, node, WHOLE, alloc::vec![node]);
                }
                // Each owes a different number of periods.
                let used = (u64::from(node) + 2) * PERIOD_NS / 50;
                s.charge(0, 100 + node, used, used);
            }
            let f = s.shares();
            let ends: Vec<u64> = f.caps.iter().filter_map(|c| c.until).collect();
            assert_eq!(ends.len(), CAPS as usize);
            f.sooner = Vec::with_capacity(ends.len());
            let room = f.sooner.capacity();
            for node in 0..CAPS {
                for key in [100 + node, 200 + node] {
                    f.set_cell(key, node, WHOLE, Vec::new());
                }
            }
            for node in 0..CAPS {
                f.set_cap(node, change, PERIOD_NS / 2);
            }
            f.retain(|_| false);
            f.uncap();
            assert_eq!((&f.sooner, f.sooner.capacity()), (&ends, room));
        }
    }

    /// Design D3 of `owe-cap-overrun`: what is owed outlives a new value of
    /// the cap, and the stop ends when the new one says; without the cap,
    /// at once.
    #[test]
    fn a_new_cap_keeps_the_debt() {
        let budget = PERIOD_NS / 10;
        let owes = || owing(budget, PERIOD_NS, PERIOD_NS);
        let mut s = owes();
        assert_eq!(s.next_wake(), Some(10 * PERIOD_NS), "nine more to pay");
        s.shares().set_cap(7, Some(3 * budget), PERIOD_NS);
        s.unhold();
        assert_eq!(s.next_wake(), Some(4 * PERIOD_NS), "three times as fast");
        let mut s = owes();
        s.shares().set_cap(7, Some(budget / 2), PERIOD_NS);
        s.shares().set_cap(7, Some(budget), PERIOD_NS);
        s.unhold();
        assert_eq!(s.next(0, 9 * PERIOD_NS), None, "lower, then as before");
        assert_eq!(s.next(0, 10 * PERIOD_NS), Some(1));
        let mut s = owes();
        s.shares().set_cap(7, None, PERIOD_NS);
        s.unhold();
        assert_eq!(s.next(0, PERIOD_NS), Some(1), "no cap, no debt");
    }

    /// Design D3 of `owe-cap-overrun`: the debt moves to a resumed cell's
    /// new identifier, and in even parts to the cells an end keeps.
    #[test]
    fn a_debt_moves() {
        let budget = PERIOD_NS / 10;
        let mut s = owing(budget, PERIOD_NS, PERIOD_NS);
        s.shares().rekey_cap(7, 8);
        s.shares().set_cap(8, Some(budget), 4 * PERIOD_NS);
        s.shares().set_cell(2, 0, WHOLE, alloc::vec![8]);
        s.place(2);
        assert_eq!(s.remove(2), Some((2, Some(10 * PERIOD_NS))), "all of it");
        s.shares().set_cap(4, Some(budget / 2), 0);
        let half = [4, 3].map(|to| (8, to, 2, budget / 2));
        s.shares().hand_down(half.into_iter(), 4 * PERIOD_NS);
        for id in [3, 4] {
            s.shares().set_cell(id, 0, WHOLE, alloc::vec![id]);
            s.place(id);
            let until = s.remove(id).expect("there").1;
            assert_eq!(until, Some(10 * PERIOD_NS), "half and half");
        }
    }

    /// What a kept cell owes, its part of an ended one's debt or its own if
    /// that is more, it pays by its new cap from the end on, whatever its cap
    /// was: the new value that comes two periods later changes nothing
    /// (change `pay-by-the-new-cap`).
    #[test]
    fn a_kept_cell_pays_by_its_new_cap() {
        const B: u64 = PERIOD_NS / 10;
        const END: u64 = 4 * PERIOD_NS + B;
        let until = |s: &mut Scheduler<u32, Fair>| {
            s.place(4);
            s.remove(4).expect("there").1.map(|at| at / PERIOD_NS)
        };
        // Its cap before, what it used up to when, whether it gets a part
        // of six budgets, and the period it may run in again, if stopped.
        for (own, ns, at, part, want) in [
            (B, 0, 0, true, Some(10)),
            (B / 4, 0, 0, true, Some(10)),
            (B, B / 2, END, true, Some(10)),
            (B, B / 2, END, false, None),
            // Eight budgets left at the end, by its cap before: sixteen now.
            (B, 12 * B, 2 * PERIOD_NS, true, Some(20)),
            (B, 12 * B, 2 * PERIOD_NS, false, Some(20)),
            // Eleven left, by the lower one: twenty-two now, so sooner.
            (B / 4, 12 * B, 2 * PERIOD_NS, true, Some(26)),
            (B / 4, 12 * B, 2 * PERIOD_NS, false, Some(26)),
        ] {
            let what = (own, ns, at, part);
            let mut s = owing(B, PERIOD_NS, PERIOD_NS);
            s.shares().set_cap(4, Some(own), 0);
            s.shares().set_cap(5, Some(B), 0);
            s.shares().set_cell(4, 0, WHOLE, alloc::vec![4]);
            s.charge(0, 4, ns, at);
            s.place(4); // to sleep until its stop ends, if stopped
            let from = if part { 7 } else { 5 };
            s.shares().hand_down([(from, 4, 2, B / 2)].into_iter(), END);
            s.unhold();
            s.remove(1);
            let wakes = s.next_wake().map(|at| at / PERIOD_NS);
            assert!(wakes <= want, "{what:?}: asleep until {wakes:?}");
            s.remove(4);
            assert_eq!(until(&mut s), want, "{what:?}");
            s.shares().set_cap(4, Some(B / 2), 6 * PERIOD_NS);
            assert_eq!(s.shares().sooner(), None, "{what:?}");
            assert_eq!(until(&mut s), want, "{what:?}, with the shares");
        }
    }

    /// A cell running on several CPUs is in no queue: once its cap is used
    /// up, no other CPU joins it nor wakes for its deadlines until the
    /// period ends (design D2 of `charge-gangs`).
    #[test]
    fn a_held_entry_takes_no_more_cpus() {
        let mut s = Scheduler::switchable(2);
        s.set_shares(Some(Fair::new(2)));
        let fair = s.shares().as_mut().unwrap();
        fair.set_domain(0, DEFAULT_WEIGHT);
        fair.set_cap(7, Some(SLICE_NS), 0);
        fair.set_cell(1, 0, WHOLE, alloc::vec![7]);
        s.place(1);
        let mut gangs = crate::Gangs::new();
        gangs.start(0, s.next(0, 0).unwrap());
        gangs.offer(1, 2, Some(5));
        assert_eq!(gangs.next_wake(|k, _| !s.held(k)), Some(5));
        s.charge(1, 1, SLICE_NS, SLICE_NS); // CPU 1 ran it and left
        assert!(s.held(1));
        assert_eq!(gangs.join_where(1, SLICE_NS, |k| !s.held(k)), None);
        assert_eq!(gangs.next_wake(|k, _| !s.held(k)), None);
        assert_eq!(s.next(1, PERIOD_NS), None, "it is in no queue");
        assert!(!s.held(1), "a new period");
        assert_eq!(gangs.join_where(1, PERIOD_NS, |k| !s.held(k)), Some(1));
    }

    #[test]
    fn retain_forgets_cells_caps_and_empty_domains() {
        let mut s = Scheduler::fair(1);
        domains(&mut s, &[100, 100], &[2, 1]);
        s.shares().set_cap(0, Some(PERIOD_NS / 10), 0);
        s.shares().set_cell(0, 0, WHOLE / 2, alloc::vec![0]);
        s.shares().retain(|key| key != 0 && key != 100);
        assert!(s.shares().cell(1).is_some());
        assert!(s.shares().cell(0).is_none());
        assert!(s.shares().caps.is_empty(), "node 0 left");
        let domains: Vec<u32> = s.shares().domains.iter().map(|d| d.id).collect();
        assert_eq!(domains, [0], "domain 1 has no cell left");
    }

    /// What one step of [`lanes_follow_the_queues`] does.
    #[derive(Debug, Clone)]
    enum Op {
        /// Entry `.0` is forgotten and the domains without entries, and
        /// known again if `.1`.
        Forget(u32, bool),
        /// Every entry has share `.0` of its domain.
        Shares(u64),
        Take(usize),
        Preempt(usize, u64),
        Sleep(usize, u64),
        Tick(u64),
        Host(u32),
        /// Entry `.0` moves to domain `.1` (a tree change).
        Move(u32, u32),
        /// The kernel worked `.1` ns for entry `.0`, wherever that is.
        Work(u32, u64),
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            (0usize..4).prop_map(Op::Take),
            (0usize..4, 1..=SLICE_NS).prop_map(|(c, n)| Op::Preempt(c, n)),
            (0usize..4, 1u64..20).prop_map(|(c, d)| Op::Sleep(c, d)),
            (1u64..10).prop_map(Op::Tick),
            (0u32..12).prop_map(Op::Host),
            (0u32..12, 0u32..5).prop_map(|(k, d)| Op::Move(k, d)),
            (0u32..12, any::<bool>()).prop_map(|(k, b)| Op::Forget(k, b)),
            (1u64..5).prop_map(|n| Op::Shares(WHOLE / n)),
            (0u32..12, 1..=SLICE_NS).prop_map(|(k, n)| Op::Work(k, n)),
        ]
    }

    /// The parts of each domain's weight are where its cells that are queued
    /// or run are, all of the weight and no more; what a CPU weighs is the
    /// sum of those on it, and its clock goes by that.
    fn parts_add_up(s: &mut Scheduler<u32, Fair>) {
        s.refresh();
        let f = s.shares();
        let cpus = f.clocks.len() as u64;
        for d in f.domains.iter() {
            let parts = d.lanes.iter().map(|l| l.load).sum::<u64>();
            assert!(parts <= d.weight, "{parts} of {}", d.weight);
            assert!(d.busy == 0 || parts >= d.weight - 2 * cpus, "{parts}");
            assert!(d.lanes.iter().all(|l| (l.load > 0) == (l.count > 0)));
        }
        for (q, clock) in f.clocks.iter().enumerate() {
            let on = f.domains.iter().map(|d| d.lanes[q].load).sum::<u64>();
            assert_eq!(clock.load, on, "CPU {q}");
            assert!(on == 0 || clock.inv == reciprocal(on), "CPU {q}");
        }
    }

    /// Learning the changes since the last time gives what learning every
    /// queue again does. (But for the place of those `worked`
    /// for while they were queued, which is only learnt with a change.)
    fn learnt_whole(s: &mut Scheduler<u32, Fair>, worked: &BTreeSet<u32>) {
        let mut again = s.clone();
        s.refresh();
        let seen = |s: &mut Scheduler<u32, Fair>| {
            let f = s.shares();
            let mut all = Vec::new();
            for m in f.cells.iter() {
                let Account {
                    share, vtime, owed, ..
                } = m.account;
                let id = f.domains[m.dom as usize].id;
                let at = (m.on, m.home, m.runs);
                all.push(alloc::format!(
                    "cell {} in {id} at {at:?}: {share} {vtime} {owed}",
                    m.key
                ));
            }
            for d in f.domains.iter() {
                let count = f
                    .cells
                    .iter()
                    .filter(|m| f.domains[m.dom as usize].id == d.id);
                assert_eq!(count.count(), d.cells as usize);
                all.push(alloc::format!("domain {}: {} {:b}", d.id, d.busy, d.on));
                for (q, l) in d.lanes.iter().enumerate() {
                    let mut heap: Vec<_> = l.heap.iter().collect();
                    heap.sort_unstable_by_key(|s| s.arrival);
                    let heap: Vec<_> = heap
                        .iter()
                        .map(|s| {
                            (
                                (!worked.contains(&s.key)).then_some(s.finish),
                                s.key,
                                s.cell,
                            )
                        })
                        .collect();
                    let queued = if heap.is_empty() { 0 } else { l.queued };
                    let Paced { weight, vtime, .. } = l.account;
                    all.push(alloc::format!(
                        "on {q}: {heap:?} {queued} {} {} {} {} {weight} {vtime}",
                        l.count,
                        l.load,
                        l.owed,
                        l.clock
                    ));
                    let listed = f.clocks[q].present.get(l.listed as usize);
                    assert!(listed.is_none_or(|&p| f.domains[p as usize].id == d.id));
                    assert!(l.heap.is_empty() || listed.is_some());
                    assert!((1..l.heap.len()).all(|i| !l.heap[i].before(&l.heap[(i - 1) / 2])));
                }
            }
            for c in &f.clocks {
                let mut strays = c.strays.clone();
                strays.sort_unstable();
                assert_eq!(strays, c.strays);
                all.push(alloc::format!("clock {} {} {strays:?}", c.vtime, c.load));
            }
            all.push(alloc::format!("{} work", f.working));
            all
        };
        (again.shares().dirty, again.shares().whole) = (true, true);
        again.refresh();
        for (one, all) in seen(s).iter().zip(&seen(&mut again)) {
            assert_eq!(one, all);
        }
    }

    proptest! {
        /// The per-CPU heaps follow the queues through every interleaving
        /// of takes, preemptions, sleeps, removals by key and tree changes:
        /// no entry is lost or held twice, and a CPU finds nothing only
        /// when no queue holds anything and no sleeper is due.
        #[test]
        fn lanes_follow_the_queues(
            cpus in 1usize..5,
            entries in 1u32..12,
            ops in proptest::collection::vec((op(), any::<bool>()), 1..300),
        ) {
            let mut s = Scheduler::fair(cpus);
            for e in 0..entries {
                s.shares().set_domain(e % 3, 100 * (e % 3 + 1));
                s.shares().set_cell(e, e % 3, WHOLE / 4, Vec::new());
                s.place(e);
            }
            let mut running: Vec<Option<u32>> = alloc::vec![None; cpus];
            let mut worked = BTreeSet::new();
            let mut now = 0;
            // Several changes may come before they are learnt.
            for (op, learn) in ops {
                match op {
                    Op::Take(c) if c < cpus && running[c].is_none() => {
                        let due = s.next_wake().is_some_and(|t| t <= now);
                        let work = s.runnable() > 0 || due;
                        running[c] = s.next(c, now);
                        prop_assert_eq!(running[c].is_some(), work);
                    }
                    Op::Preempt(c, ns) if c < cpus => {
                        if let Some(e) = running[c].take() {
                            s.requeue_charged(c, e, || (ns, now));
                        }
                    }
                    Op::Sleep(c, d) if c < cpus => {
                        if let Some(e) = running[c].take() {
                            s.sleep(e, now + d);
                        }
                    }
                    Op::Tick(d) => now += d,
                    Op::Host(e) if e < entries && !running.contains(&Some(e)) => {
                        let (got, wake) = s.remove(e).expect("in the scheduler");
                        prop_assert_eq!(got, e);
                        match wake {
                            Some(t) => s.sleep(e, t),
                            None => {
                                s.place(e);
                            }
                        }
                    }
                    Op::Work(e, ns) => {
                        s.charge(0, e, ns, now);
                        worked.insert(e);
                    }
                    Op::Move(e, d) if e < entries => {
                        s.shares().set_domain(d, 100);
                        s.shares().set_cell(e, d, WHOLE / 2, Vec::new());
                    }
                    Op::Forget(e, back) if e < entries => {
                        s.shares().retain(|k| k != e);
                        if back {
                            s.shares().set_cell(e, e % 3, WHOLE / 2, Vec::new());
                        }
                    }
                    Op::Shares(share) => {
                        for m in s.shares().cells.places.iter().map(|m| (m.key, m.dom)).collect::<Vec<_>>() {
                            if m.0 != NOWHERE {
                                let d = s.shares().domains[m.1 as usize].id;
                                s.shares().set_cell(m.0, d, share, Vec::new());
                            }
                        }
                    }
                    _ => {}
                }
                if learn {
                    learnt_whole(&mut s, &worked);
                    parts_add_up(&mut s);
                }
            }
            let held = running.iter().flatten().count();
            prop_assert_eq!(s.len() + held, entries as usize);
            let mut seen = alloc::collections::BTreeSet::new();
            let end = now + 100;
            for c in 0..cpus {
                while let Some(e) = s.next(c, end) {
                    prop_assert!(seen.insert(e), "{} twice", e);
                }
            }
            prop_assert_eq!(seen.len() + held, entries as usize);
        }

        /// Putting an entry back charged in one call
        /// ([`Scheduler::requeue_charged`], which charges and queues it in
        /// one call to the share when no cap counts it) picks the same
        /// entries as charging it, then putting it back.
        #[test]
        fn requeue_charged_is_charge_then_requeue(
            cpus in 1usize..4,
            capped in proptest::collection::vec(any::<bool>(), 1..10),
            slices in proptest::collection::vec((0usize..4, 1..=2 * SLICE_NS), 1..200),
        ) {
            let mut one = Scheduler::fair(cpus);
            let mut two = Scheduler::fair(cpus);
            for s in [&mut one, &mut two] {
                s.shares().set_cap(7, Some(PERIOD_NS / 4), 0);
                for (e, &cap) in capped.iter().enumerate() {
                    let (e, d) = (e as u32, e as u32 % 3);
                    s.shares().set_domain(d, 100 * (d + 1));
                    let caps = if cap { alloc::vec![7] } else { Vec::new() };
                    s.shares().set_cell(e, d, WHOLE / 2, caps);
                    s.place(e);
                }
            }
            let mut now = 0;
            for (c, ns) in slices {
                let c = c % cpus;
                let (a, b) = (one.next(c, now), two.next(c, now));
                prop_assert_eq!(a, b);
                now += ns;
                if let Some(e) = a {
                    one.requeue_charged(c, e, || (ns, now));
                    two.charge(c, e, ns, now);
                    two.requeue(c, e);
                }
            }
        }

        /// The same while other CPUs run cells too, and take from each other's
        /// queues, with slices too short for a look at the other CPUs, one
        /// domain or more, cells that wait, and the tables learnt again at any
        /// time.
        #[test]
        fn short_slices_are_charged_alike_in_one_call_or_two(
            cpus in 2usize..5,
            of in prop::collection::vec(0u32..3, 1..10),
            steps in prop::collection::vec((0usize..5, 1..100_000u64, 0..20u32), 1..300),
        ) {
            let mut both = [Scheduler::fair(cpus), Scheduler::fair(cpus)];
            for s in &mut both {
                for (e, &d) in (0..).zip(&of) {
                    s.shares().set_domain(d, 100 * (d + 1));
                    s.shares().set_cell(e, d, WHOLE / 2, Vec::new());
                    s.place(e);
                }
            }
            let (mut now, mut runs) = (0, alloc::vec![None::<u32>; cpus]);
            for (c, ns, again) in steps {
                let c = c % cpus;
                now += ns;
                let [one, two] = &mut both;
                if again == 0 {
                    one.shares().set_domain(of[0], 100 * (of[0] + 1));
                    two.shares().set_domain(of[0], 100 * (of[0] + 1));
                }
                if again == 1 {
                    for s in [&mut *one, &mut *two] {
                        (0..of.len() as u32).for_each(|k| _ = s.wake(c, k, |_| ()));
                    }
                }
                if let Some(e) = runs[c].filter(|_| (2..6).contains(&again)) {
                    for s in [&mut *one, &mut *two] {
                        s.charge(c, e, ns, now);
                        s.wait(e, e, None);
                    }
                } else if let Some(e) = runs[c] {
                    two.charge(c, e, ns, now);
                    prop_assert_eq!(one.requeue_charged(c, e, || (ns, now)), two.requeue(c, e));
                }
                runs[c] = one.next(c, now);
                prop_assert_eq!(runs[c], two.next(c, now));
                // What each domain is owed on each CPU.
                let owed = |s: &mut Scheduler<u32, Fair>| -> Vec<u64> {
                    let lanes = s.shares().domains.iter().flat_map(|d| &d.lanes);
                    lanes.map(|l| l.account.vtime).collect()
                };
                prop_assert_eq!(owed(one), owed(two));
            }
        }

        /// Busy domains share 1,000 slices by their weights within one
        /// slice, whatever their numbers of cells.
        #[test]
        fn domains_get_their_weights(
            domains_cells in proptest::collection::vec((1u32..=10_000, 1u32..=16), 2..6),
        ) {
            let (weights, cells): (Vec<u32>, Vec<u32>) = domains_cells.into_iter().unzip();
            let mut s = Scheduler::fair(1);
            domains(&mut s, &weights, &cells);
            let got = run(&mut s, 1_000, &mut 0, |_| SLICE_NS);
            let slices = per_domain(&got, weights.len());
            prop_assert!(within_one_slice(&slices, &weights, 1_000), "{:?}", slices);
        }

        /// Two busy domains, one cell each, with slices of any length, as a
        /// host that stops the CPU in the middle of one stretches them (a
        /// busy host under TCG, a descheduled vCPU), each charged as it
        /// lasted, and one CPU stepping through the queues of several (as
        /// `Host::step` does): after every slice, each domain's CPU time is
        /// within the longest slice yet of its weight's part of the total
        /// (design D23: within one slice), and is what
        /// [`Fair::domain_charged_ns`] reads.
        #[test]
        fn stretched_slices_stay_within_one_slice(
            cpus in 1usize..5,
            weights in (1u32..=10_000, 1u32..=10_000),
            lens in proptest::collection::vec(1..=20 * SLICE_NS, 1..300),
        ) {
            stretched(cpus, &[weights.0, weights.1], &lens)?;
        }

        /// The same with three to six domains, and slices of any length
        /// among short ones (change `fix-fair-bound`): within the longest
        /// slice yet, whatever the number of domains.
        #[test]
        fn many_domains_stay_within_one_stretched_slice(
            cpus in 1usize..5,
            weights in proptest::collection::vec(1u32..=10_000, 3..=6),
            lens in lens(),
        ) {
            stretched(cpus, &weights, &lens)?;
        }

        /// The same with work of the kernel of any length for some of them.
        #[test]
        fn work_keeps_to_the_weights(
            cpus in 1usize..5,
            weights in proptest::collection::vec(50u32..=1000, 2..=5),
            works in proptest::collection::vec((0usize..5, 1..=50 * SLICE_NS), 1..=6),
            lens in proptest::collection::vec(SLICE_NS / 4..=2 * SLICE_NS, 1..50),
        ) {
            worked(cpus, &weights, &works, &lens)?;
        }

        /// The cells of one domain share it by their flattened weights,
        /// approximately (design D23: exact between domains only): within
        /// two slices.
        #[test]
        fn cells_get_their_shares(weights in proptest::collection::vec(1u32..=10_000, 2..6)) {
            let mut s = Scheduler::fair(1);
            s.shares().set_domain(0, DEFAULT_WEIGHT);
            let sum: u64 = weights.iter().map(|&w| u64::from(w)).sum();
            for (c, &w) in weights.iter().enumerate() {
                s.shares().set_cell(c as u32, 0, WHOLE * u64::from(w) / sum, Vec::new());
                s.place(c as u32);
            }
            let got = run(&mut s, 1_000, &mut 0, |_| SLICE_NS);
            let slices: Vec<u64> = (0..weights.len() as u32)
                .map(|c| got.get(&c).copied().unwrap_or(0) / SLICE_NS)
                .collect();
            prop_assert!(within(&slices, &weights, 1_000, 2), "{:?}", slices);
        }

        /// While a domain is idle the busy ones share by their weights
        /// within one slice; once it is back it does not take back the time
        /// it did not use (it gets no more than its weight's part and one
        /// slice), and the others' lag from before is under a slice more.
        #[test]
        fn an_idle_domains_share_goes_to_the_others(
            weights in proptest::collection::vec(1u32..=10_000, 3..6),
            idle in 0usize..3,
        ) {
            let mut s = Scheduler::fair(1);
            let cells = alloc::vec![1; weights.len()];
            domains(&mut s, &weights, &cells);
            let idle_key = idle as u32 * 100;
            s.remove(idle_key);
            let mut now = 0;
            let got = run(&mut s, 1_000, &mut now, |_| SLICE_NS);
            let mut busy = weights.clone();
            busy[idle] = 0;
            let slices = per_domain(&got, weights.len());
            prop_assert!(within_one_slice(&slices, &busy, 1_000), "while idle: {:?}", slices);
            s.place(idle_key);
            let got = run(&mut s, 1_000, &mut now, |_| SLICE_NS);
            let slices = per_domain(&got, weights.len());
            let sum: u64 = weights.iter().map(|&w| u64::from(w)).sum();
            let back = slices[idle] * sum;
            prop_assert!(back <= 1_000 * u64::from(weights[idle]) + sum,
                "took back: {:?}", slices);
            prop_assert!(within(&slices, &weights, 1_000, 2), "after: {:?}", slices);
        }

        /// Design D1 of `owe-cap-overrun`: spinning cells under a cap, on
        /// one or more CPUs, with slices of any length: from the start, and
        /// over any stretch of time, they use no more than the cap gives in
        /// that time, a budget (two for a stretch that begins within a
        /// period), and a slice per CPU.
        #[test]
        fn what_runs_past_a_cap_is_paid(
            budget_ms in 1u64..60,
            cpus in 1usize..5,
            lens in proptest::collection::vec(1u64..=120 * 1_000_000, 1..8),
        ) {
            let budget = budget_ms * 1_000_000;
            let mut s = Scheduler::fair(cpus);
            s.shares().set_domain(0, DEFAULT_WEIGHT);
            s.shares().set_cap(1000, Some(budget), 0);
            for c in 0..cpus as u32 {
                s.shares().set_cell(c, 0, WHOLE / cpus as u64, alloc::vec![1000]);
                s.place(c);
            }
            // The slice each CPU runs: its cell, start and end.
            let mut on = alloc::vec![None::<(u32, u64, u64)>; cpus];
            let mut ran = Vec::new();
            let mut now = 0;
            for step in 0..400usize {
                for (cpu, on) in on.iter_mut().enumerate().filter(|(_, o)| o.is_none()) {
                    *on = s.next(cpu, now).map(|k| (k, now, now + lens[(step + cpu) % lens.len()]));
                }
                let ends = on.iter().flatten().map(|o| o.2).min();
                now = ends.into_iter().chain(s.next_wake()).min().expect("cells stay");
                for (cpu, on) in on.iter_mut().enumerate() {
                    if let Some((key, start, _)) = on.take_if(|o| o.2 <= now) {
                        s.requeue_charged(cpu, key, || (now - start, now));
                        ran.push((start, now));
                    }
                }
            }
            let longest = lens.iter().max().unwrap() * cpus as u64;
            for &(from, _) in ran.iter().step_by(7).chain([&(0, 0)]) {
                let budgets = if from == 0 { 1 } else { 2 };
                let mut used = 0;
                for &(a, b) in ran.iter().filter(|r| r.1 > from) {
                    used += b - a.max(from);
                    let most = u128::from(b - from) * u128::from(budget) / u128::from(PERIOD_NS)
                        + u128::from(budgets * budget + longest);
                    prop_assert!(u128::from(used) <= most,
                        "{} ns from {} to {}, at most {}", used, from, b, most);
                }
            }
        }

        /// A capped subtree next to a busy domain never runs more than its
        /// cap plus one slice in a period, and the busy domain gets the
        /// rest.
        #[test]
        fn caps_hold(
            cap_ms in 1u64..100,
            cells in 1u32..5,
            lens in proptest::collection::vec(1u64..=SLICE_NS, 1..8),
        ) {
            let mut s = Scheduler::fair(1);
            domains(&mut s, &[100, 100], &[cells, 1]);
            // Node 1000, domain 0's root, is capped; its cells name it.
            s.shares().set_cap(1000, Some(cap_ms * 1_000_000), 0);
            for c in 0..cells {
                s.shares().set_cell(c, 0, WHOLE / u64::from(cells), alloc::vec![1000]);
            }
            let mut now = 0;
            let mut capped = BTreeMap::<u64, u64>::new();
            let mut other = BTreeMap::<u64, u64>::new();
            for step in 0..2_000usize {
                let Some(key) = s.next(0, now) else {
                    now = s.next_wake().unwrap();
                    continue;
                };
                let ns = lens[step % lens.len()];
                let period = now / PERIOD_NS;
                now += ns;
                s.charge(0, key, ns, now);
                s.requeue(0, key);
                let into = if key < 100 { &mut capped } else { &mut other };
                *into.entry(period).or_insert(0) += ns;
            }
            for (&period, &ns) in &capped {
                prop_assert!(ns <= cap_ms * 1_000_000 + SLICE_NS,
                    "period {}: {} ns", period, ns);
            }
            for period in 0..now / PERIOD_NS {
                let total = capped.get(&period).unwrap_or(&0) + other.get(&period).unwrap_or(&0);
                prop_assert!(total + 2 * SLICE_NS >= PERIOD_NS, "period {} idle", period);
            }
        }
    }

    /// How a cell of [`side_by_side`] behaves.
    #[derive(Debug, Clone)]
    struct Habit {
        /// A slice's length, in tenths of a nominal one.
        run: u64,
        /// How many slices in ten end asleep.
        sleeps: u64,
        /// How long it sleeps, in microseconds.
        nap: u64,
    }

    /// Runs `domains` (weight, cells) on `cpus` CPUs that each take, run and
    /// give back cells at their own pace, for `slices` slices.
    ///
    /// - A cell alone in its domain waits no longer than its weight gives,
    ///   however far apart the CPUs' clocks are.
    /// - However its cells sleep, move and share the work, a domain is
    ///   charged no more than the fastest of the CPUs' clocks went on, and,
    ///   always runnable, no less than the slowest did, but for one longest
    ///   slice a CPU and two more.
    fn side_by_side(cpus: usize, domains: &[(u32, Vec<Habit>)], slices: usize, seed: u64) {
        let mut rng = seed;
        let mut below = |n: u64| {
            rng = rng
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (rng >> 33) % n
        };
        let mut s = Scheduler::<u32, Fair>::fair(cpus);
        let mut cells = Vec::new();
        for (d, (weight, habits)) in domains.iter().enumerate() {
            s.shares().set_domain(d as u32, *weight);
            for h in habits {
                let key = cells.len() as u32;
                s.shares().set_cell(key, d as u32, WHOLE, Vec::new());
                cells.push((d, h.clone(), Some(0)));
                s.place(key);
            }
        }
        let total: u64 = domains.iter().map(|d| u64::from(d.0)).sum();
        // When each CPU's slice ends, how long it is and whose it is.
        let mut cpu: Vec<(u64, u64, Option<u32>)> =
            (0..cpus).map(|c| (c as u64, 0, None)).collect();
        // What the fastest and the slowest clock went on, in all.
        let (mut fast, mut slow) = (0u64, 0u64);
        let mut clocks = vec![0u64; cpus];
        for _ in 0..slices {
            let c = (0..cpus).min_by_key(|&c| cpu[c].0).expect("a CPU");
            let (now, ns, who) = cpu[c];
            if let Some(key) = who {
                let (_, habit, ready) = &mut cells[key as usize];
                if below(10) < habit.sleeps {
                    s.charge(c, key, ns, now);
                    s.sleep(key, now + habit.nap * 1000);
                    *ready = None;
                } else {
                    s.requeue_charged(c, key, || (ns, now));
                    *ready = Some(now);
                }
            }
            if below(50) == 0 {
                s.shares().set_domain(0, domains[0].0); // learnt again
            }
            s.wake_due(c, now, |key| cells[*key as usize].2 = Some(now));
            cpu[c] = match s.next(c, now) {
                Some(key) => {
                    let (d, habit, ready) = &cells[key as usize];
                    let weight = u64::from(domains[*d].0);
                    let waited = now - ready.expect("runnable");
                    let most = s.shares().longest.max(SLICE_NS) * (2 * total / weight + 3);
                    assert!(
                        domains[*d].1.len() > 1 || waited <= most,
                        "cell {key} waited {waited} ns, of at most {most}"
                    );
                    let run = (habit.run * SLICE_NS / 10 + below(SLICE_NS / 10)).max(1);
                    (now + run, run, Some(key))
                }
                None => (now + SLICE_NS / 100, 0, None),
            };
            let f = s.shares();
            let (mut least, mut most) = (u64::MAX, 0);
            for (clock, last) in f.clocks.iter().zip(&mut clocks) {
                let on = clock.vtime.wrapping_sub(*last);
                *last = clock.vtime;
                (least, most) = (least.min(on), most.max(on));
            }
            (slow, fast) = (slow + least, fast + most);
            for (d, (weight, habits)) in domains.iter().enumerate() {
                let inv = reciprocal(u64::from(*weight) * PARTS);
                let got = paced(f.domain_charged_ns(d as u32).expect("known"), inv);
                let slack = paced(f.longest * (cpus as u64 + 2), inv);
                assert!(
                    got <= fast + slack,
                    "domain {d}: {got} of at most {fast} + {slack}"
                );
                assert!(
                    habits.iter().all(|h| h.sleeps > 0) || got + slack >= slow,
                    "domain {d}: {got} + {slack} of at least {slow}"
                );
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(400))]
        #[test]
        fn domains_share_side_by_side(
            cpus in 1usize..=4,
            domains in prop::collection::vec(
                (prop_oneof![Just(100u32), Just(100), 50u32..400], prop::collection::vec(
                    (0u64..20, prop_oneof![Just(0u64), 0u64..=10], 1u64..30_000)
                        .prop_map(|(run, sleeps, nap)| Habit { run, sleeps, nap }), 1..4)), 1..10),
            seed in any::<u64>(),
        ) {
            side_by_side(cpus, &domains, 3000, seed);
        }
    }

    /// A domain that slept until its CPU's clock went half round, so that it
    /// seems ahead of it, waits no more than one that owes all it can.
    #[test]
    fn a_clock_that_goes_round_delays_nobody() {
        let mut s = Scheduler::<u32, Fair>::fair(1);
        for key in 0..2 {
            s.shares().set_domain(key, 100);
            s.shares().set_cell(key, key, WHOLE, Vec::new());
        }
        s.place(0);
        assert_eq!(s.next(0, 0), Some(0));
        s.requeue_charged(0, 0, || (SLICE_NS, SLICE_NS));
        let f = s.shares();
        f.clocks[0].vtime += 1 << 63;
        f.domains[0].lanes[0].account.vtime += 1 << 63;
        s.place(1);
        let slices = (2..20).take_while(|&n| {
            let key = s.next(0, n * SLICE_NS).expect("two runnable");
            s.requeue_charged(0, key, || (SLICE_NS, (n + 1) * SLICE_NS));
            key != 1
        });
        assert!(slices.count() <= 7);
    }

    /// A cell that becomes runnable looks at one of its domain's cells there,
    /// however many are queued.
    #[test]
    fn arrivals_do_not_walk_the_queue() {
        const CELLS: u32 = 2000;
        let mut s = Scheduler::<u32, Fair>::fair(1);
        for key in 0..CELLS {
            s.shares()
                .set_cell(key, 0, WHOLE / u64::from(1 + key % 3), Vec::new());
        }
        s.place(0);
        LOOKS.set(0);
        (1..CELLS).for_each(|key| {
            s.place(key);
        });
        assert!(LOOKS.get() <= CELLS as usize, "{} looks", LOOKS.get());
    }

    /// A change of the tree looks at the queued cells of the domains it
    /// changes, not at all that are queued.
    #[test]
    fn a_change_looks_at_no_other_domain() {
        const DOMAINS: u32 = 1000;
        let mut s = Scheduler::<u32, Fair>::fair(4);
        s.shares().few = usize::MAX; // no looks at the domains' trees
        for key in 0..10 * DOMAINS {
            s.shares()
                .set_cell(key, key % DOMAINS, WHOLE / 10, Vec::new());
            s.place(key);
        }
        let looks = |s: &mut Scheduler<u32, Fair>, change: &dyn Fn(&mut Fair)| {
            s.refresh();
            LOOKS.set(0);
            change(s.shares());
            assert!(s.next(0, 0).is_some());
            LOOKS.get()
        };
        let set = |f: &mut Fair, key, d| f.set_cell(key, d, WHOLE / 11, Vec::new());
        assert!(looks(&mut s, &|f| set(f, 5, 5)) <= 10, "another share");
        assert!(looks(&mut s, &|f| set(f, 5, 6)) <= 21, "another domain");
        assert!(looks(&mut s, &|f| f.retain(|k| k != 7)) <= 10, "one ended");
        assert_eq!(looks(&mut s, &|f| f.set_domain(8, 50)), 0, "a weight");
        // All told again, and nothing changed.
        let same = |f: &mut Fair| {
            for d in 0..DOMAINS {
                f.set_domain(d, if d == 8 { 50 } else { DEFAULT_WEIGHT });
            }
            f.retain(|_| true);
        };
        assert_eq!(looks(&mut s, &same), 0, "nothing");
        // One that is not queued looks at none of its own domain either.
        let new = |f: &mut Fair| set(f, 20 * DOMAINS, 9);
        assert_eq!(looks(&mut s, &new), 0, "a new one");
        assert_eq!(looks(&mut s, &|f| set(f, 20 * DOMAINS, 10)), 0, "it moves");
        let ends = |f: &mut Fair| f.retain(|k| k != 7 && k != 20 * DOMAINS);
        assert_eq!(looks(&mut s, &ends), 0, "it ends");
    }

    /// A child of a root comes, weighs more and ends: nobody else's share
    /// changes, but those of its own children.
    #[test]
    fn a_child_of_a_root_changes_no_other_share() {
        let shares = |nodes: &[(u32, Option<u32>, u32)]| Nodes::of(nodes.iter().copied()).shares();
        let mut tree = alloc::vec![(0, None, 100), (1, Some(0), 100), (2, Some(1), 300)];
        let before = shares(&tree);
        for weight in [1, 10_000] {
            tree.push((3, Some(0), weight));
            assert_eq!(shares(&tree)[..3], before, "beside {weight}");
            tree.pop();
        }
        // A full parent of the heaviest: far from the end of 64 bits.
        let full = (1..=1024).map(|key| (key, Some(0), 10_000));
        tree = [(0, None, 10_000)].into_iter().chain(full).collect();
        let sum = shares(&tree).iter().map(|&s| u128::from(s)).sum::<u128>();
        assert!(sum < 1 << 48);
    }

    /// What the children of cell 3 do in [`beside`], each until it leaves.
    #[derive(Debug, Clone, Copy)]
    enum Way {
        /// Runs so many slices and ends.
        Ends(u32),
        /// Is suspended after each slice, and resumed as a new cell.
        Resumes,
        /// Makes a child that runs one slice, after which both end.
        Grandchild,
        /// Moves between the parents 4 and 5, children of 3, after each slice.
        Moves,
        /// Weighs 1 when it is charged and queued, and more as it waits.
        Reweighed,
        /// Sleeps while its twin runs, by turns.
        Turns,
    }

    /// A child: the cell that runs, the other cell of [`Way::Grandchild`] or
    /// [`Way::Turns`], what it does and how many slices it ran.
    struct Child {
        key: u32,
        other: u32,
        way: Way,
        ran: u32,
    }

    /// The cells of one domain, whose root 1 waits, and their scheduler.
    struct Family {
        s: Scheduler<u32, Fair>,
        tree: Nodes,
        next: u32,
    }

    impl Family {
        /// Adds a cell: `key`, or a new one if that is 0.
        fn add(&mut self, key: u32, parent: u32, weight: u32) -> u32 {
            self.next += 1;
            let key = if key == 0 { self.next } else { key };
            self.tree
                .set(key, (parent != 0).then_some(parent), weight, None);
            key
        }

        /// Tells the scheduler the shares, as the kernel does.
        fn tell(&mut self) {
            self.tree.tell_all(self.s.shares());
        }

        fn share(&mut self, key: u32) -> f64 {
            self.s.shares().cell(key).expect("there").account.share as f64
        }

        fn enter(&mut self, way: Way, weight: u32) -> Child {
            let mut key = self.add(0, 3, weight);
            let other = match way {
                Way::Grandchild => {
                    let runs = self.add(0, key, weight);
                    core::mem::replace(&mut key, runs)
                }
                Way::Turns => self.add(0, 3, weight),
                _ => key,
            };
            self.tell();
            self.s.place(key);
            Child {
                key,
                other,
                way,
                ran: 0,
            }
        }

        /// `child` ran a slice on `cpu` and was charged; `None` once it ended.
        fn ran(&mut self, cpu: usize, mut child: Child, weight: u32) -> Option<Child> {
            let Child { key, other, .. } = child;
            child.ran += 1;
            match child.way {
                Way::Ends(slices) if child.ran < slices => {
                    self.s.requeue(cpu, key);
                }
                Way::Ends(_) | Way::Grandchild => {
                    self.tree.0.retain(|&k, _| k != key && k != other);
                    self.tell();
                    return None;
                }
                Way::Resumes => {
                    let node = self.tree.0.remove(&key).expect("there");
                    child.key = self.add(0, node.parent.unwrap_or(0), weight);
                    self.tell();
                    self.s.place(child.key);
                }
                Way::Moves => {
                    self.add(key, 4 + child.ran % 2, weight);
                    self.tell();
                    self.s.requeue(cpu, key);
                }
                Way::Reweighed => {
                    self.add(key, 3, 1);
                    self.tell();
                    self.s.requeue(cpu, key);
                    self.add(key, 3, weight);
                    self.tell();
                }
                Way::Turns => {
                    (child.key, child.other) = (other, key);
                    self.s.place(other);
                }
            }
            Some(child)
        }
    }

    /// `busy` cells of weight 100, each with `idle` children, always have
    /// work on `cpus` CPUs (0: one that steps through two queues), beside
    /// cell 3, whose children do as `ways` says, `at_once` at a time, for
    /// `rounds` slices. However long that is, the busy cells get their part
    /// of the time as if the children that can run at each moment were there
    /// for good: on one CPU, to within a slice for each cell that can run,
    /// and two; on several, where a CPU runs what its own queue holds, at
    /// least half of it. And no busy cell waits longer, at its share, than a
    /// slice for each cell that can run, and two more for each of several
    /// CPUs: it may come to one whose clock it is a slice ahead of.
    fn beside(
        (cpus, busy, idle): (usize, u32, u32),
        (makers, weight, rounds): (u32, u32, u64),
        (ways, at_once): (&[Way], usize),
    ) -> Result<(), TestCaseError> {
        // No CPU: one steps through the queues of two.
        let stepping = cpus == 0;
        let cpus = cpus.max(1);
        let mut f = Family {
            s: Scheduler::fair(if stepping { 2 } else { cpus }),
            tree: Nodes::default(),
            next: 1000,
        };
        f.add(1, 0, 100);
        f.add(3, 1, makers);
        f.add(4, 3, 1);
        f.add(5, 3, 1);
        for b in 100..100 + busy {
            f.add(b, 1, 100);
            (0..idle).for_each(|_| _ = f.add(0, b, 100));
        }
        f.tell();
        (100..100 + busy).for_each(|b| _ = f.s.place(b));
        let mut ways = ways.iter().copied().cycle();
        let mut children: Vec<Child> = Vec::new();
        let (mut got, mut due) = (0.0, 0.0);
        let mut waited = alloc::vec![0.0; busy as usize];
        let cells = f64::from(busy) + at_once as f64;
        let longest = if cpus == 1 {
            cells
        } else {
            cells + 2.0 * cpus as f64
        };
        for round in 0..rounds {
            while children.len() < at_once {
                let child = f.enter(ways.next().expect("some"), weight);
                children.push(child);
            }
            let theirs: f64 = children.iter().map(|c| f.share(c.key)).sum();
            // The busy cells are alike.
            let part = f.share(100) / (theirs + f.share(100) * f64::from(busy));
            let part = (part * cpus as f64).min(1.0);
            due += part * f64::from(busy);
            let now = round * SLICE_NS;
            let ran: Vec<u32> = match stepping {
                true => f.s.next_oldest(now).into_iter().collect(),
                false => (0..cpus).filter_map(|c| f.s.next(c, now)).collect(),
            };
            prop_assert_eq!(ran.len(), cpus, "enough can run");
            for (waited, key) in waited.iter_mut().zip(100..) {
                *waited = if ran.contains(&key) {
                    0.0
                } else {
                    *waited + part
                };
                prop_assert!(*waited <= longest, "{} waits {} slices", key, waited);
            }
            for (cpu, key) in ran.into_iter().enumerate() {
                f.s.charge(cpu, key, SLICE_NS, now + SLICE_NS);
                if key < 1000 {
                    got += 1.0;
                    f.s.requeue(cpu, key);
                    continue;
                }
                let at = children.iter().position(|c| c.key == key);
                let child = children.swap_remove(at.expect("a child"));
                children.extend(f.ran(cpu, child, weight));
            }
        }
        let least = if cpus == 1 { due } else { due / 2.0 };
        prop_assert!(got >= least - cells, "got {} slices, due {}", got, due);
        let most = due + cells + 2.0;
        prop_assert!(cpus > 1 || got <= most, "got {}, due {}", got, due);
        Ok(())
    }

    /// [`beside`] children that all do the same.
    #[test]
    fn cells_that_come_and_go_get_no_more() {
        let ways = [
            Way::Ends(1),
            Way::Ends(3),
            Way::Resumes,
            Way::Grandchild,
            Way::Moves,
            Way::Reweighed,
            Way::Turns,
        ];
        for way in ways {
            for (idle, makers, weight) in [(3, 100, 100), (0, 1000, 10_000), (0, 50, 1)] {
                for at_once in [1, 3] {
                    for (cpus, busy) in [(0, 1), (1, 1), (4, 6)] {
                        let cells = (cpus, busy, idle);
                        let ran = beside(cells, (makers, weight, 600), (&[way], at_once));
                        ran.unwrap_or_else(|e| panic!("{way:?} {cells:?} {weight} {at_once}: {e}"));
                    }
                }
            }
        }
    }

    /// A cell that slept while the one other cell of its domain with work ran
    /// takes turns with it from then on, even if it wakes as that one runs.
    #[test]
    fn a_cell_is_not_paid_for_its_sleep() {
        let mut s = Scheduler::fair(1);
        domains(&mut s, &[100], &[2]);
        assert_eq!(s.next(0, 0), Some(0));
        s.requeue(0, 0);
        assert_eq!(s.next(0, 0), Some(1)); // which sleeps
        let mut now = 0;
        run(&mut s, 500, &mut now, |_| SLICE_NS);
        let key = s.next(0, now).expect("runnable");
        s.place(1);
        now += SLICE_NS;
        s.charge(0, key, SLICE_NS, now);
        s.requeue(0, key);
        let got = run(&mut s, 100, &mut now, |_| SLICE_NS);
        assert_eq!((got[&0], got[&1]), (50 * SLICE_NS, 50 * SLICE_NS));
    }

    /// A cell that runs for less than a slice, then blocks for less than one,
    /// beside others that always have work, gets its part, or as much as it
    /// can use if it waits for one slice of theirs each time.
    #[test]
    fn a_cell_that_blocks_briefly_gets_its_part() {
        const MS: u64 = 1_000_000;
        let bursts = [MS, 3 * MS, SLICE_NS - 1];
        for (others, part) in [(1, 2), (1, 10), (3, 4), (3, 50)] {
            for (burst, pause) in bursts.map(|b| [(b, MS / 10), (b, MS)]).concat() {
                let mut s: Scheduler<u32, Fair> = Scheduler::fair(1);
                s.shares().set_domain(0, 100);
                let rest = (WHOLE - WHOLE / part) / others;
                s.shares().set_cell(0, 0, WHOLE / part, Vec::new());
                (1..=others as u32).for_each(|k| s.shares().set_cell(k, 0, rest, Vec::new()));
                (0..=others as u32).for_each(|k| _ = s.place(k));
                let (mut now, mut got, mut wakes) = (0, 0, u64::MAX);
                while now < 3000 * SLICE_NS {
                    let key = s.next(0, now).expect("some have work");
                    let ns = if key == 0 { burst } else { SLICE_NS };
                    now += ns;
                    if wakes < now {
                        s.place(0);
                        wakes = u64::MAX;
                    }
                    s.charge(0, key, ns, now);
                    if key == 0 {
                        (got, wakes) = (got + ns, now + pause);
                    } else {
                        s.requeue(0, key);
                    }
                }
                let got = got as f64 / now as f64;
                let most = burst as f64 / (burst + SLICE_NS) as f64;
                let due = most.min(1.0 / part as f64);
                assert!(got > 0.95 * due, "1/{part}, {burst} ns: {got} of {due}");
            }
        }
    }

    /// What a cell is owed stays its own: it runs again soon after it blocks,
    /// but one that comes in its place, its child or a copy of it, or itself
    /// after a while in another domain, waits as any new cell does.
    #[test]
    fn what_a_cell_is_owed_is_its_own() {
        #[derive(Debug, PartialEq)]
        enum Then {
            Blocks,
            IsFollowed,
            HasChild,
            MovesAndBack,
        }
        // How many slices the busy cell has before `key` runs.
        let waits = |s: &mut Scheduler<u32, Fair>, key, now: &mut u64| {
            for slices in 0..100 {
                let ran = s.next(0, *now).expect("has work");
                let ns = if ran == 0 { SLICE_NS } else { SLICE_NS / 100 };
                *now += ns;
                s.charge(0, ran, ns, *now);
                if ran == key {
                    return slices;
                }
                s.requeue(0, ran);
            }
            panic!("{key} never runs");
        };
        for then in [
            Then::Blocks,
            Then::IsFollowed,
            Then::HasChild,
            Then::MovesAndBack,
        ] {
            let mut s: Scheduler<u32, Fair> = Scheduler::fair(1);
            (0..2).for_each(|d| s.shares().set_domain(d, 100));
            s.shares().set_cell(0, 0, WHOLE / 10 * 9, Vec::new());
            s.shares().set_cell(1, 0, WHOLE / 10, Vec::new());
            (0..2).for_each(|k| _ = s.place(k));
            let mut now = 0;
            let new = waits(&mut s, 1, &mut now);
            assert!(new >= 7, "a tenth waits for nine: {new}");
            let mut next = 1;
            match then {
                Then::Blocks => {}
                Then::IsFollowed => {
                    s.shares().retain(|key| key != 1);
                    next = 2;
                }
                Then::HasChild => next = 2,
                Then::MovesAndBack => s.shares().set_cell(1, 1, WHOLE, Vec::new()),
            }
            s.shares().set_cell(next, 0, WHOLE / 10, Vec::new());
            s.place(next);
            let again = waits(&mut s, next, &mut now);
            match then {
                Then::Blocks => assert!(again <= 1, "{again} slices, though owed"),
                _ => assert!(again + 1 >= new, "{then:?}: {again} slices, not {new}"),
            }
        }
    }

    /// Two CPUs, one of which ran a cell of a small share for long and the
    /// other two cells of large ones, so that their clocks are far apart. A
    /// cell that goes from one to the other, taken from its queue there or not,
    /// takes turns with one there from then on.
    #[test]
    fn clocks_far_apart_make_no_difference() {
        for (home, stolen) in [(0, false), (1, false), (0, true), (1, true)] {
            let mut s: Scheduler<u32, Fair> = Scheduler::fair(2);
            s.shares().set_domain(0, 100);
            for (key, share) in [(0, WHOLE / 1000), (1, WHOLE / 3), (2, WHOLE / 3)] {
                s.shares().set_cell(key, 0, share, Vec::new());
            }
            let mut now = 0;
            let slice = |s: &mut Scheduler<u32, Fair>, cpu, now: &mut u64| {
                let key = s.next(cpu, *now).expect("has work");
                *now += SLICE_NS;
                s.charge(cpu, key, SLICE_NS, *now);
                key
            };
            // Cell 0 alone on CPU 0, cell 1 on CPU 1.
            (0..2).for_each(|k| _ = s.place(k));
            for _ in 0..500 {
                for cpu in 0..2 {
                    let key = slice(&mut s, cpu, &mut now);
                    assert_eq!(key, cpu as u32);
                    s.requeue(cpu, key);
                }
            }
            // From now on all weigh the same, on the CPU that is not `home`.
            (0..3).for_each(|k| s.shares().set_cell(k, 0, WHOLE / 3, Vec::new()));
            let (moves, stays, cpu) = (home as u32, 1 - home as u32, 1 - home);
            if stolen {
                // Taken from its queue by the other CPU, which was idle.
                assert_eq!(slice(&mut s, cpu, &mut now), stays);
                assert_eq!(slice(&mut s, cpu, &mut now), moves);
            } else {
                assert_eq!(slice(&mut s, home, &mut now), moves);
                assert_eq!(slice(&mut s, cpu, &mut now), stays);
            }
            // Cell 2 waits on `home`, so that the others both go to `cpu`.
            for (to, key) in [(home, 2), (cpu, stays), (cpu, moves)] {
                assert_eq!(s.requeue(to, key), to);
            }
            let mut got = [0u32; 3];
            for _ in 0..100 {
                let key = slice(&mut s, cpu, &mut now);
                got[key as usize] += 1;
                s.requeue(cpu, key);
            }
            assert!(got[0].abs_diff(got[1]) <= 2, "{home} {stolen}: {got:?}");
        }
    }

    fn way() -> impl Strategy<Value = Way> {
        prop_oneof![
            (1..4u32).prop_map(Way::Ends),
            Just(Way::Resumes),
            Just(Way::Grandchild),
            Just(Way::Moves),
            Just(Way::Reweighed),
            Just(Way::Turns),
        ]
    }

    proptest! {
        #[test]
        fn cells_that_come_and_go_get_no_more_in_any_mix(
            (cpus, busy) in prop_oneof![(0..2usize, 1..7u32), (Just(2), 2..7u32), (Just(4), 4..7u32)],
            idle in 0..4u32,
            makers in prop_oneof![Just(1), Just(10_000), 1..=1000u32],
            weight in prop_oneof![Just(1), Just(10_000), 1..=10_000u32],
            rounds in prop_oneof![Just(100), Just(600), Just(3000u64)],
            ways in proptest::collection::vec(way(), 1..6),
            at_once in 1..9usize,
        ) {
            beside((cpus, busy, idle), (makers, weight, rounds), (&ways, at_once))?;
        }
    }

    /// Runs `cells`, each its domain, one of equal weight, which all share
    /// alike and always have work, on `cpus` CPUs whose slices do not end
    /// together. Returns the least part of its due that a cell got, and the
    /// longest that one waited, in slices of its due.
    fn all_busy(cpus: usize, cells: &[u32], slices: u64, seed: u64) -> (f64, f64) {
        let domains = *cells.iter().max().expect("some") + 1;
        let of = |d: u32| cells.iter().filter(|&&c| c == d).count() as u64;
        let mut s: Scheduler<u32, Fair> = Scheduler::fair(cpus);
        for (k, &d) in (0..).zip(cells) {
            s.shares().set_cell(k, d, WHOLE / of(d), Vec::new());
        }
        (0..cells.len() as u32).for_each(|k| _ = s.place(k));
        // None is due more than a CPU: no domain has a cell alone.
        let due = |d: u32| (cpus as f64 / f64::from(domains) / of(d) as f64).min(1.0);
        let mut got = vec![0u64; cells.len()];
        let mut last = vec![0u64; cells.len()];
        // When each CPU's slice ends, and whose it is.
        let mut ends: Vec<(u64, Option<u32>)> =
            (0..cpus as u64).map(|c| (c * SLICE_NS / 9, None)).collect();
        let (mut wait, mut lens) = (0f64, vec![0; cpus]);
        // Up to a fifth longer each, as slices are.
        let mut x = seed | 1;
        let mut longer = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % (SLICE_NS / 5)
        };
        loop {
            let cpu = (0..cpus).min_by_key(|&c| ends[c].0).expect("a CPU");
            let (now, ran) = ends[cpu];
            if now > slices * SLICE_NS {
                break;
            }
            if let Some(k) = ran {
                s.requeue_charged(cpu, k, || (lens[cpu], now));
                got[k as usize] += lens[cpu];
                last[k as usize] = now;
            }
            let next = s.next(cpu, now);
            if let Some(k) = next.map(|k| k as usize) {
                let waited = (now - last[k]) as f64 / SLICE_NS as f64;
                wait = wait.max(waited * due(cells[k]));
            }
            // With nothing to run, it looks again soon.
            let run = match next {
                Some(_) => SLICE_NS + longer(),
                None => 50_000,
            };
            lens[cpu] = run;
            ends[cpu] = (now + run, next);
        }
        let parts = got.iter().zip(cells);
        let parts = parts.map(|(&g, &d)| g as f64 / (slices * SLICE_NS) as f64 / due(d));
        (parts.fold(f64::INFINITY, f64::min), wait)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(400))]
        /// Two to six roots of equal weight, each with two to five cells
        /// that always have work, however they come to the CPUs' queues:
        /// each cell gets two fifths of its due at least, and waits no more
        /// than five slices of it. No more, as the queues hold as many cells
        /// each, not as much weight.
        #[test]
        fn every_cell_runs_whatever_the_queues_hold(
            cpus in 2usize..=8,
            cells in prop::collection::vec(2usize..=5, 2..=6)
                .prop_map(|of| (0u32..).zip(of).flat_map(|(d, n)| vec![d; n]).collect::<Vec<_>>())
                .prop_shuffle(),
            seed: u64,
        ) {
            let (least, wait) = all_busy(cpus, &cells, 1000, seed);
            prop_assert!(least >= 0.4, "{least} of its due");
            prop_assert!(wait <= 5.0, "waited {wait} slices of its due");
        }
    }

    /// Of `cpus` CPUs' time, what each cell of these weights is due: by
    /// weight, at most one CPU, and what those leave shared again.
    fn due(cpus: usize, weights: &[f64]) -> Vec<f64> {
        let mut due = vec![0.0; weights.len()];
        let mut open: Vec<usize> = (0..weights.len()).collect();
        loop {
            let left = cpus as f64 - (weights.len() - open.len()) as f64;
            let sum: f64 = open.iter().map(|&i| weights[i]).sum();
            let (full, rest): (Vec<_>, Vec<_>) =
                open.iter().partition(|&&i| weights[i] * left >= sum);
            full.iter().for_each(|&i| due[i] = 1.0);
            if full.is_empty() {
                rest.iter().for_each(|&i| due[i] = weights[i] * left / sum);
            }
            if full.is_empty() || rest.is_empty() {
                return due;
            }
            open = rest;
        }
    }

    /// How many CPUs, the domains' weights, and each cell's domain and weight
    /// in it.
    type Mix = (usize, &'static [u32], &'static [(u32, u64)]);

    /// What [`by_weight`] saw.
    #[derive(Debug)]
    struct Seen {
        /// The least part of its due that a cell got, three slices more
        /// counted for each.
        least: f64,
        /// The least that a cell due a whole CPU got.
        whole: f64,
        /// The longest that one waited, in slices of its due.
        wait: f64,
        /// How many went to another CPU, for each slice.
        moves: f64,
    }

    /// Runs `cells`, each its domain and its weight in it, which always have
    /// work, on `cpus` CPUs whose slices do not end together, for `slices`;
    /// `domains` are the domains' weights.
    fn by_weight(
        cpus: usize,
        domains: &[u32],
        cells: &[(u32, u64)],
        slices: u64,
        seed: u64,
    ) -> Seen {
        let sum = |d: u32| cells.iter().filter(|c| c.0 == d).map(|c| c.1).sum::<u64>();
        let mut s: Scheduler<u32, Fair> = Scheduler::fair(cpus);
        for (d, &weight) in (0..).zip(domains) {
            s.shares().set_domain(d, weight);
        }
        for (k, &(d, weight)) in (0..).zip(cells) {
            let share = WHOLE / sum(d) * weight;
            s.shares().set_cell(k, d, share, Vec::new());
        }
        (0..cells.len() as u32).for_each(|k| _ = s.place(k));
        let weight =
            |&(d, w): &(u32, u64)| f64::from(domains[d as usize]) * w as f64 / sum(d) as f64;
        let due = due(cpus, &cells.iter().map(weight).collect::<Vec<_>>());
        let mut got = vec![0u64; cells.len()];
        let mut last = vec![0u64; cells.len()];
        // When each CPU's slice ends, and whose it is.
        let mut ends: Vec<(u64, Option<u32>)> =
            (0..cpus as u64).map(|c| (c * SLICE_NS / 9, None)).collect();
        let (mut wait, mut moves, mut lens) = (0f64, 0, vec![0; cpus]);
        // Up to a fifth longer each, as slices are.
        let mut x = seed | 1;
        let mut longer = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % (SLICE_NS / 5)
        };
        loop {
            let cpu = (0..cpus).min_by_key(|&c| ends[c].0).expect("a CPU");
            let (now, ran) = ends[cpu];
            if now > slices * SLICE_NS {
                break;
            }
            if let Some(k) = ran {
                let to = s.requeue_charged(cpu, k, || (lens[cpu], now));
                moves += u64::from(to != cpu);
                got[k as usize] += lens[cpu];
                last[k as usize] = now;
            }
            let next = s.next(cpu, now);
            if let Some(k) = next.map(|k| k as usize) {
                let waited = (now - last[k]) as f64 / SLICE_NS as f64;
                wait = wait.max(waited * due[k]);
            }
            // With nothing to run, it looks again soon.
            let run = match next {
                Some(_) => SLICE_NS + longer(),
                None => 50_000,
            };
            lens[cpu] = run;
            ends[cpu] = (now + run, next);
        }
        let all = (slices * SLICE_NS) as f64;
        let part = |more: u64| {
            let parts = got.iter().zip(&due);
            parts.map(move |(&g, &due)| ((g + more * SLICE_NS) as f64 / all / due, due))
        };
        let whole = part(0).filter(|p| p.1 == 1.0);
        Seen {
            least: part(3).map(|p| p.0).fold(f64::INFINITY, f64::min),
            whole: whole.map(|p| p.0).fold(f64::INFINITY, f64::min),
            wait,
            moves: moves as f64 / (slices * cpus as u64) as f64,
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(400))]
        /// Two to six roots, each with one to five cells that always have
        /// work, of any weights, however they come: each cell gets three
        /// quarters of its due at least, less three slices, and one due a
        /// whole CPU nearly all of it. None waits long, though no bound is
        /// promised but where all weigh the same. Few change CPU.
        #[test]
        fn every_cell_gets_its_due_whatever_the_weights(
            cpus in 2usize..=8,
            most in prop::sample::select(vec![1u32, 3, 30, 10_000]),
            domains in prop::collection::vec((0f64..1.0, prop::collection::vec(0f64..1.0, 1..=5)), 2..=6),
            order: u64,
            seed: u64,
        ) {
            let weight = |part: f64| 1 + (part * f64::from(most)) as u32;
            let weights: Vec<u32> = domains.iter().map(|d| weight(d.0)).collect();
            let cells = (0u32..).zip(&domains);
            let cells = cells.flat_map(|(d, of)| of.1.iter().map(move |&w| (d, weight(w).into())));
            let mut cells: Vec<(u32, u64)> = cells.collect();
            // In some other order.
            let len = cells.len();
            (0..len).for_each(|i| cells.swap(i, (order >> i) as usize % len));
            let seen = by_weight(cpus, &weights, &cells, 2000, seed);
            prop_assert!(seen.least >= 0.75, "{seen:?}");
            prop_assert!(seen.whole >= 0.95, "{seen:?}");
            let longest = if most == 1 { 5.0 } else { 10.0 };
            prop_assert!(seen.wait <= longest, "{seen:?}");
            prop_assert!(seen.moves <= 0.2, "{seen:?}");
        }
    }

    /// Mixes that a search for the longest wait found: cells due a CPU each
    /// beside small ones, and a heavy cell that comes to a CPU where many
    /// small ones and one due much wait.
    #[test]
    fn nobody_is_left_behind_a_heavy_cell() {
        let cells = [
            (0, 2942),
            (1, 24044),
            (1, 69332),
            (1, 16984),
            (2, 927),
            (1, 3443),
            (0, 193),
            (1, 16430),
            (1, 8117),
        ];
        let crowd = |small: u32| {
            let weights = (0..small).map(|_| 2).chain([2000, 60_000]);
            let cells = (0..small + 2).map(|d| (d, 1));
            (2, weights.collect::<Vec<u32>>(), cells.collect::<Vec<_>>())
        };
        let mixes = [
            (4, vec![39902, 32, 39870], cells.to_vec()),
            crowd(12),
            crowd(40),
        ];
        for (cpus, domains, cells) in mixes {
            for seed in 0..20 {
                let seen = by_weight(cpus, &domains, &cells, 4000, seed << 40 | 1);
                assert!(seen.wait <= 10.0, "{}, {seed}: {seen:?}", cells.len());
                assert!(seen.least >= 0.75, "{}, {seed}: {seen:?}", cells.len());
            }
        }
    }

    /// Two mixes in which only the one that waited longest for its weight, of
    /// the first few in line, may go: with the first in line alone a small
    /// cell of a heavy one's domain never runs, and by age alone a heavy cell
    /// waits for the crowd.
    #[test]
    fn the_one_that_waited_longest_for_its_weight_goes() {
        let small = [
            (0, 441),
            (0, 425),
            (0, 43260),
            (0, 426),
            (0, 589_642),
            (1, 1),
        ];
        let mixes = [
            (4, vec![53720, 30], small.to_vec(), 5049458963479944973),
            (
                4,
                vec![4, 3, 1, 6, 7, 2, 4, 829, 4424, 286, 27066],
                vec![
                    (1, 1),
                    (6, 1),
                    (3, 1),
                    (9, 1),
                    (7, 1),
                    (1, 24315),
                    (4, 1),
                    (10, 1),
                    (8, 1),
                    (0, 1),
                    (6, 4458),
                    (8, 84521),
                    (4, 4342),
                    (5, 1),
                    (4, 19916),
                    (1, 2476),
                    (4, 16422),
                    (5, 8755),
                    (0, 6280),
                    (3, 19520),
                    (5, 7499),
                    (4, 13403),
                    (1, 742),
                    (5, 17223),
                    (2, 8857),
                    (2, 2408),
                    (6, 1907),
                    (2, 1),
                    (2, 10265),
                    (2, 4432),
                    (5, 13751),
                    (2, 8050),
                    (4, 7485),
                    (4, 6324),
                    (3, 6005),
                    (2, 5713),
                    (3, 2566),
                ],
                597218759539638460,
            ),
        ];
        for (cpus, domains, cells, seed) in mixes {
            let seen = by_weight(cpus, &domains, &cells, 1500, seed);
            assert!(seen.wait <= 5.0 && seen.least >= 0.75, "{seen:?}");
        }
    }

    /// The loads of the heaviest domains do not overflow.
    #[test]
    fn any_weight_can_be_parted() {
        let cells = [(0, 742), (0, 716), (0, 1_000_000), (0, 556), (1, 1)];
        for weight in [97765, 1 << 31, u32::MAX] {
            let seen = by_weight(2, &[weight, weight / 100], &cells, 1500, 1);
            assert!(seen.wait <= 5.0 && seen.least >= 0.75, "{weight}: {seen:?}");
        }
    }

    /// Numbers below the one asked for, the same ones each time.
    fn dice() -> impl FnMut(u64) -> u64 {
        let mut x = 1u64;
        move |n| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        }
    }

    /// What the longest waits are now, so that they grow no more unseen: in
    /// the worst mix that a search found, in which cells of one domain wait
    /// for another of their own, and in any thousand mixes.
    #[test]
    fn waits_grow_no_longer() {
        let cells = [
            (0, 6841),
            (0, 6853),
            (0, 12239),
            (1, 976),
            (1, 6050),
            (1, 8198),
            (1, 2687),
        ];
        let seen = by_weight(4, &[177, 8773], &cells, 6000, 13808416148659754311);
        assert!(seen.wait <= 8.0 && seen.least >= 0.9, "{seen:?}");
        let mut below = dice();
        for i in 0..1000 {
            let cpus = 2 + below(7) as usize;
            let top = [1, 3, 30, 10_000][i % 4];
            let domains: Vec<u32> = (0..2 + below(5)).map(|_| 1 + below(top) as u32).collect();
            let mut cells = Vec::new();
            for _ in 0..5 {
                for d in 0..domains.len() as u32 {
                    if cells.len() < domains.len() || below(2) == 0 {
                        cells.push((d, 1 + below(top)));
                    }
                }
            }
            let seen = by_weight(cpus, &domains, &cells, 2000, below(u64::MAX));
            let case = std::format!("{cpus} {domains:?} {cells:?}: {seen:?}");
            assert!(seen.wait <= 5.0 && seen.least >= 0.9, "{case}");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(200))]
        /// Two to eighty roots of one cell each that always has work, of any
        /// weights: none waits more than eight slices of its due.
        #[test]
        fn no_root_waits_more_than_eight_slices(
            cpus in 2usize..=8,
            top in prop::sample::select(vec![3f64, 100.0, 10_000.0]),
            parts in prop::collection::vec((0f64..1.0).prop_map(|p| p * p * p), 2..=80),
            seed: u64,
        ) {
            let domains: Vec<u32> = parts.iter().map(|p| 1 + (p * top) as u32).collect();
            let cells: Vec<_> = (0..domains.len() as u32).map(|d| (d, 1)).collect();
            let seen = by_weight(cpus, &domains, &cells, 2000, seed);
            prop_assert!(seen.wait <= 8.0 && seen.least >= 0.75, "{seen:?}");
        }
    }

    /// The wait does not grow with a crowd of roots, whatever the weights of
    /// a few others beside it.
    #[test]
    fn a_crowd_of_roots_waits_no_longer_than_a_few() {
        for cpus in [2, 4] {
            for small in [10u32, 40, 640] {
                for heavy in [&[7611, 1582, 1582, 1582][..], &[7611], &[5000, 5000, 5000]] {
                    let sum: u32 = heavy.iter().sum();
                    let part = |h: &u32| (u64::from(h * small) * 3000 / u64::from(sum)) as u32;
                    let mut domains = vec![100; small as usize];
                    domains.extend(heavy.iter().map(part));
                    let cells: Vec<_> = (0..domains.len() as u32).map(|d| (d, 1)).collect();
                    let slices = 2000 + 20 * u64::from(small);
                    let seen = by_weight(cpus, &domains, &cells, slices, 77);
                    let case = std::format!("{cpus}, {small}, {heavy:?}: {seen:?}");
                    assert!(seen.wait <= 3.5 && seen.least >= 0.9, "{case}");
                }
            }
        }
    }

    /// Two mixes in which a cell with more weight than a CPU's part of it all
    /// waits: it is not handed on to a CPU that got more time, where others
    /// would wait for it in turn.
    #[test]
    fn a_cell_due_a_cpu_is_not_handed_on() {
        let mixes: [(Mix, u64); 2] = [
            (
                (
                    8,
                    &[1, 2, 3, 1],
                    &[
                        (2, 3),
                        (0, 2),
                        (1, 1),
                        (1, 2),
                        (1, 1),
                        (2, 1),
                        (3, 3),
                        (0, 2),
                        (0, 1),
                        (0, 1),
                        (0, 2),
                    ],
                ),
                6498770245402985283,
            ),
            (
                (
                    7,
                    &[9, 4, 4, 1, 9],
                    &[
                        (0, 5),
                        (0, 28),
                        (4, 12),
                        (4, 29),
                        (2, 9),
                        (1, 25),
                        (3, 25),
                        (3, 30),
                    ],
                ),
                3761698028546799766,
            ),
        ];
        for ((cpus, domains, cells), seed) in mixes {
            let seen = by_weight(cpus, domains, cells, 4000, seed);
            assert!(seen.wait <= 3.0, "{seen:?}");
        }
    }

    /// While one domain alone has work its cells go by the length of the
    /// queues, whatever their weights: the queues stay even beside a heavy
    /// one, until another domain comes.
    #[test]
    fn the_cells_of_one_domain_fill_the_queues_evenly() {
        let mut s: Scheduler<u32, Fair> = Scheduler::fair(3);
        for k in 0..9 {
            let share = if k == 0 { WHOLE / 2 } else { WHOLE / 16 };
            s.shares().set_cell(k, 0, share, Vec::new());
        }
        s.shares().set_cell(9, 1, WHOLE, Vec::new());
        (0..9).for_each(|k| _ = s.place(k));
        let round = |s: &mut Scheduler<u32, Fair>, now: u64| {
            let ran: Vec<_> = (0..3).map(|cpu| s.next(cpu, now)).collect();
            for (cpu, k) in ran
                .into_iter()
                .enumerate()
                .filter_map(|(c, k)| Some((c, k?)))
            {
                s.requeue_charged(cpu, k, || (SLICE_NS, now + SLICE_NS));
            }
            let lens = s.queues.iter().map(|q| q.len());
            lens.clone().max().unwrap() - lens.min().unwrap()
        };
        for i in 0..300 {
            assert!(round(&mut s, i * SLICE_NS) <= 1);
        }
        s.place(9);
        let uneven = (300..600).filter(|i| round(&mut s, i * SLICE_NS) > 1);
        assert!(uneven.count() > 150, "by weight");
        assert!(s.remove(9).is_some());
        (600..700).for_each(|i| _ = round(&mut s, i * SLICE_NS));
        for i in 700..900 {
            assert!(round(&mut s, i * SLICE_NS) <= 1, "alone again");
        }
    }

    /// A crowd of one domain on four CPUs, four that stay and eight that the
    /// first CPU's host ends once they ran, each followed by another that is a
    /// root of its own until the host puts it into the domain: a second domain
    /// with work for a moment, over and over. Those that stay lose nothing by
    /// it.
    #[test]
    fn cells_made_as_roots_take_nothing_from_those_that_stay() {
        const CPUS: usize = 4;
        let mut s: Scheduler<u32, Fair> = Scheduler::fair(CPUS);
        // Of equal weight, but for a tenth.
        let share = |k: u32| if k < 4 { WHOLE / 9 } else { WHOLE / 72 * 5 };
        let mut live: Vec<u32> = (0..12).collect();
        for &k in &live {
            s.shares().set_cell(k, 0, share(k) / 2, Vec::new());
            s.place(k);
        }
        let (mut ran, mut joins, mut next) = (Vec::new(), None::<u32>, 12);
        let mut ends = [(0u64, 0u64, None::<u32>); CPUS];
        let (mut stay, mut all) = (0, 0);
        let mut below = dice();
        for _ in 0..20_000 {
            let c = (0..CPUS).min_by_key(|&c| ends[c].0).expect("a CPU");
            let (now, ns, who) = ends[c];
            if let Some(k) = who {
                all += ns;
                stay += if k < 4 { ns } else { 0 };
                s.requeue_charged(c, k, || (ns, now));
                ran.extend((k >= 4).then_some(k));
            }
            ran.retain(|k| live.contains(k));
            let mut host = false;
            if c == 0
                && let Some(k) = joins.take()
            {
                s.shares().set_cell(k, 0, share(k) / 2, Vec::new());
                s.shares().retain(|k| live.contains(&k));
                host = true;
            } else if c == 0 && !ran.is_empty() {
                let k = ran.remove(0);
                if s.remove(k).is_none() {
                    let on = ends.iter_mut().find(|e| e.2 == Some(k));
                    on.expect("runs").2 = None;
                }
                live.retain(|&l| l != k);
                live.push(next);
                s.shares().set_cell(next, next, WHOLE, Vec::new());
                s.shares().retain(|k| live.contains(&k));
                s.place(next);
                (joins, next, host) = (Some(next), next + 1, true);
            }
            ends[c] = match host {
                true => (now + below(SLICE_NS / 2) + 1, 0, None),
                false => {
                    let ns = SLICE_NS / 2 + below(SLICE_NS);
                    (now + ns, ns, s.next(c, now))
                }
            };
        }
        // A little less than four of nine parts, as the last are roots at first.
        assert!(9 * stay > 4 * all * 9 / 10, "{stay} of {all}");
    }

    /// A crowd of one domain, one of them heavy, goes by the length of the
    /// queues while alone and by weight while another domain has work. That
    /// one comes and goes over and over: it gets no more than its part of the
    /// time, and no cell of the crowd gets more than its due without it or
    /// than the length of the queues gives it, or waits longer than under the
    /// worse of the two rules.
    #[test]
    fn one_domain_or_two_over_and_over_buys_nothing() {
        const CROWD: usize = 9;
        let run = |visitor: Option<(u64, u64)>| {
            let mut s: Scheduler<u32, Fair> = Scheduler::fair(2);
            for k in 0..CROWD as u32 {
                let share = if k == 0 { WHOLE / 2 } else { WHOLE / 16 };
                s.shares().set_cell(k, 0, share, Vec::new());
            }
            s.shares().set_cell(CROWD as u32, 1, WHOLE, Vec::new());
            // Its part, of two CPUs.
            s.shares().set_domain(1, 25);
            let mut habits = vec![(0, 0); CROWD];
            habits.extend(visitor);
            (0..habits.len() as u32).for_each(|k| _ = s.place(k));
            side(&mut s, 2, &habits, 0, (0, 8000))
        };
        let (alone, both) = (run(None), run(Some((0, 0))));
        for (runs, naps) in [(1, 1), (10, 10), (100, 100), (1, 30), (30, 1), (300, 700)] {
            let habit = (runs * SLICE_NS / 10, naps * SLICE_NS / 10);
            let seen = run(Some(habit));
            let case = std::format!("{habit:?}: {:?} {:?}", seen.got, seen.turn);
            assert!(seen.got[CROWD] <= 0.4 * 1.05, "{case}");
            // The heavy one, and the longest of the others.
            for (of, due) in [(0..1, 1.0), (1..CROWD, 0.125)] {
                let most = |v: &[f64]| v[of.clone()].iter().copied().fold(0.0, f64::max);
                let got = most(&alone.got).max(due);
                let turn = most(&alone.turn).max(most(&both.turn));
                assert!(most(&seen.got) <= 1.05 * got, "{got}: {case}");
                assert!(most(&seen.turn) <= turn + 1.0, "{turn}: {case}");
            }
        }
    }

    /// Mixes that need one step of the choice of a CPU each: that a CPU with
    /// much less gets a cell at once, and that none goes to a CPU that got
    /// more time but has as much.
    #[test]
    fn cells_go_where_there_is_less() {
        let mixes: [Mix; 2] = [
            (
                8,
                &[5, 137, 3889, 9955],
                &[
                    (1, 1045),
                    (1, 1033),
                    (0, 1409),
                    (0, 8189),
                    (3, 7799),
                    (0, 7218),
                    (0, 6248),
                    (2, 5878),
                    (0, 4383),
                    (3, 6220),
                    (2, 3046),
                    (2, 3432),
                ],
            ),
            (
                6,
                &[1, 1, 1],
                &[
                    (2, 1),
                    (1, 1),
                    (1, 2),
                    (1, 3),
                    (2, 3),
                    (2, 1),
                    (1, 3),
                    (0, 3),
                    (0, 3),
                    (1, 1),
                ],
            ),
        ];
        for (cpus, domains, cells) in mixes {
            for seed in 0..40 {
                let seen = by_weight(cpus, domains, cells, 2000, (seed + 1) << 40 | 1);
                assert!(seen.least >= 0.85, "{seed}: {seen:?}");
                assert!(seen.wait <= 5.0, "{seed}: {seen:?}");
            }
        }
    }

    /// Cells of one weight, one or two more than the CPUs, or one more than
    /// twice as many, each in its domain or all but one in one: no way to
    /// queue them is even, and yet all get the same.
    #[test]
    fn cells_that_do_not_divide_evenly_take_turns() {
        for n in [5, 6, 9] {
            let each: Vec<_> = (0..n).map(|k| (k, 1)).collect();
            let but_one: Vec<_> = (0..n).map(|k| (u32::from(k + 1 == n), 1)).collect();
            let weights = [vec![100; n as usize], vec![100 * (n - 1), 100]];
            for (domains, cells) in weights.iter().zip([each, but_one]) {
                let seen = by_weight(4, domains, &cells, 4000, 1);
                assert!(seen.least >= 0.95, "{domains:?}: {seen:?}");
            }
        }
    }

    /// What each entry `0..habits.len()` got while CPUs ran side by side.
    struct Side {
        /// The part of a CPU.
        got: Vec<f64>,
        /// The CPUs each ran on.
        on: Vec<u64>,
        /// How many times each ran on another CPU than the last time.
        moves: Vec<u32>,
        /// The longest each waited from when it woke until it ran, in slices.
        wait: Vec<f64>,
        /// The longest from one slice to the next of each that always has
        /// work, in slices.
        turn: Vec<f64>,
    }

    /// Runs the entries of `s` from slice `from` to slice `until`. Each runs
    /// for some time and sleeps for some, as `habits` says (0: it always has
    /// work); one that sleeps wakes on CPU `waker`.
    fn side(
        s: &mut Scheduler<u32, Fair>,
        cpus: usize,
        habits: &[(u64, u64)],
        waker: usize,
        (from, until): (u64, u64),
    ) -> Side {
        let n = habits.len();
        let (start, end) = (from * SLICE_NS, until * SLICE_NS);
        let mut ends: Vec<(u64, u64, Option<u32>)> = (0..cpus as u64)
            .map(|c| (start + c * SLICE_NS / 9, 0, None))
            .collect();
        let mut left: Vec<u64> = habits.iter().map(|h| h.0).collect();
        let (mut got, mut on) = (vec![0u64; n], vec![0u64; n]);
        let (mut last, mut moves) = (vec![usize::MAX; n], vec![0; n]);
        let (mut due, mut wait) = (vec![0; n], vec![0u64; n]);
        let (mut ran_at, mut turn) = (vec![start; n], vec![0u64; n]);
        loop {
            let cpu = (0..cpus).min_by_key(|&c| ends[c].0).expect("a CPU");
            let (now, ns, ran) = ends[cpu];
            if now > end {
                break;
            }
            ends[cpu].2 = None;
            if let Some(k) = ran {
                let (i, (run, nap)) = (k as usize, habits[k as usize]);
                got[i] += ns;
                ran_at[i] = now;
                left[i] = left[i].saturating_sub(ns);
                if nap != 0 && left[i] == 0 {
                    left[i] = run;
                    s.charge(cpu, k, ns, now);
                    s.sleep(k, now + nap);
                    due[i] = now + nap;
                } else {
                    s.requeue_charged(cpu, k, || (ns, now));
                }
            }
            s.wake_due(waker, now, |_| ());
            for due in due
                .iter_mut()
                .filter(|due| **due <= now && **due != 0 && **due < u64::MAX / 2)
            {
                *due = u64::MAX - now;
            }
            let next = s.next(cpu, now);
            let ns = next.map_or(50_000, |k| {
                let i = k as usize;
                let woke = u64::MAX - core::mem::replace(&mut due[i], 0);
                wait[i] = wait[i].max(now.saturating_sub(woke));
                if habits[i].1 == 0 {
                    turn[i] = turn[i].max(now - ran_at[i]);
                }
                moves[i] += u32::from(last[i] != cpu && last[i] != usize::MAX);
                (last[i], on[i]) = (cpu, on[i] | 1 << cpu);
                match habits[i].1 {
                    0 => SLICE_NS,
                    _ => left[i].min(SLICE_NS),
                }
            });
            ends[cpu] = (now + ns, ns, next);
        }
        // Those that still ran go on some other time.
        for (cpu, (_, ns, ran)) in ends.into_iter().enumerate() {
            ran.map(|k| s.requeue_charged(cpu, k, || (ns, end)));
        }
        let got = got.iter().map(|&t| t as f64 / (end - start) as f64);
        Side {
            got: got.collect(),
            on,
            moves,
            wait: wait.iter().map(|&w| w as f64 / SLICE_NS as f64).collect(),
            turn: turn.iter().map(|&t| t as f64 / SLICE_NS as f64).collect(),
        }
    }

    /// Roots of these weights, each with one cell, all placed.
    fn roots(cpus: usize, weights: impl IntoIterator<Item = u32>) -> Scheduler<u32, Fair> {
        let mut s: Scheduler<u32, Fair> = Scheduler::fair(cpus);
        let weights = (0..).zip(weights);
        let keys = weights.map(|(k, weight)| {
            s.shares().set_domain(k, weight);
            s.shares().set_cell(k, k, WHOLE, Vec::new());
            k
        });
        let last = keys.last().expect("a root");
        (0..=last).for_each(|k| _ = s.place(k));
        s
    }

    fn least(of: &[f64]) -> f64 {
        of.iter().copied().fold(f64::INFINITY, f64::min)
    }

    /// Light cells that run briefly and sleep, and always wake on the CPU of
    /// a heavy one, get their due beside others that always have work, or as
    /// much as they can use if they wait for one slice each time. The heavy
    /// one keeps its CPU.
    #[test]
    fn light_cells_do_not_wait_behind_a_heavy_one() {
        const MS: u64 = 1_000_000;
        for (cpus, busy, light) in [(4, 4, 1), (4, 4, 6), (4, 8, 20), (8, 12, 10)] {
            for (run, nap) in [(MS, 5 * MS), (MS, MS / 10), (5 * MS, MS)] {
                let due = (cpus as f64 - 1.0) / f64::from(busy + light);
                let can = run as f64 / (run + nap + SLICE_NS) as f64;
                let weights = [10_000].into_iter().chain((0..busy + light).map(|_| 100));
                let mut s = roots(cpus, weights);
                let habit = |k| if k <= busy { (0, 0) } else { (run, nap) };
                let habits: Vec<_> = (0..=busy + light).map(habit).collect();
                let seen = side(&mut s, cpus, &habits, 0, (0, 4000));
                let (others, sleepers) = seen.got[1..].split_at(busy as usize);
                let case = std::format!("{cpus} {busy} {light} {run} {nap}: {:?}", seen.got);
                assert!(seen.got[0] >= 0.95, "the heavy one, {case}");
                assert!(
                    least(sleepers) >= 0.75 * due.min(can),
                    "of {due}, {can}, {case}"
                );
                assert!(least(others) >= 0.75 * due, "the busy ones, {case}");
            }
        }
    }

    /// A light cell that wakes on the CPU of a heavy one waits a few slices at
    /// most, however little it runs and whether or not that CPU looked for a
    /// better one just before.
    #[test]
    fn a_cell_that_wakes_beside_a_heavy_one_runs_soon() {
        const US: u64 = 1000;
        let habits = [
            (5, 100),
            (5, 3000),
            (100, 1000),
            (400, 7000),
            (1000, 13_000),
        ];
        for (cpus, busy, light) in [(4, 4, 1), (4, 8, 4), (4, 4, 12), (8, 8, 4), (8, 8, 12)] {
            for (run, nap) in habits {
                let weights = [10_000].into_iter().chain((0..busy + light).map(|_| 100));
                let mut s = roots(cpus, weights);
                let habit = |k| {
                    if k <= busy {
                        (0, 0)
                    } else {
                        (run * US, nap * US)
                    }
                };
                let habits: Vec<_> = (0..=busy + light).map(habit).collect();
                let seen = side(&mut s, cpus, &habits, 0, (0, 4000));
                let wait = seen.wait.iter().copied().fold(0.0, f64::max);
                assert!(wait <= 3.0, "{cpus} {busy} {light} {run} {nap}: {wait}");
            }
        }
    }

    /// Small cells beside large ones of their domain, for long: what one is
    /// owed goes along each time it goes to another CPU, and what the others
    /// are owed stays.
    #[test]
    fn small_cells_lose_nothing_as_they_go_about() {
        let all: [Mix; 2] = [
            (
                4,
                &[1686, 3427, 6702],
                &[
                    (2, 194),
                    (1, 8042),
                    (1, 777),
                    (2, 1292),
                    (1, 8231),
                    (2, 4069),
                    (0, 5407),
                    (2, 1789),
                    (2, 8264),
                    (0, 46),
                ],
            ),
            (
                3,
                &[3031, 6667, 2728, 3750, 7522],
                &[
                    (2, 6867),
                    (3, 2231),
                    (2, 266),
                    (0, 219),
                    (2, 1820),
                    (0, 4501),
                    (3, 22),
                    (0, 6195),
                    (0, 7077),
                    (3, 5575),
                    (2, 8992),
                    (4, 7740),
                    (2, 4453),
                    (1, 9505),
                ],
            ),
        ];
        for (cpus, domains, cells) in all {
            let seen = by_weight(cpus, domains, cells, 20_000, 1);
            assert!(seen.least >= 0.9, "{seen:?}");
        }
    }

    /// The cells of one domain come and go together, or stop just before
    /// their slices end, all woken on one CPU, so that the loads of the CPUs
    /// change as much as a domain can make them. Others that always have
    /// work keep their part, and the domain gets no more than its own.
    #[test]
    fn a_domain_that_comes_and_goes_takes_nothing() {
        const MS: u64 = 1_000_000;
        for cells in [1u32, 4, 12] {
            for habit in [
                (9_900_000, 1000),
                (MS, MS),
                (10 * MS, 10 * MS),
                (35 * MS, 80 * MS),
            ] {
                let mut s: Scheduler<u32, Fair> = Scheduler::fair(4);
                for k in 0..4 + cells {
                    let share = if k < 4 {
                        WHOLE
                    } else {
                        WHOLE / u64::from(cells)
                    };
                    s.shares().set_cell(k, k.min(4), share, Vec::new());
                }
                (0..4 + cells).for_each(|k| _ = s.place(k));
                let habits: Vec<_> = (0..4 + cells)
                    .map(|k| if k < 4 { (0, 0) } else { habit })
                    .collect();
                let seen = side(&mut s, 4, &habits, 0, (0, 4000));
                let (others, its) = seen.got.split_at(4);
                let its = its.iter().sum::<f64>();
                let case = std::format!("{cells} {habit:?}: {:?}", seen.got);
                assert!(least(others) >= 0.75 * 0.8, "{case}");
                assert!(its <= 0.8 * 1.05, "{its}, {case}");
            }
        }
    }

    /// CPUs 2 and 3 are the set of one domain: its three cells share them,
    /// the others share the rest by weight, and none goes across.
    #[test]
    fn cells_spread_within_their_sets() {
        let mut s: Scheduler<u32, Fair> = Scheduler::fair(4);
        s.set_sets(crate::Sets::new(4, (0..3).map(|k| (k, 0b1100)).collect()));
        for k in 0..6 {
            s.shares()
                .set_domain(k.max(2), if k == 5 { 300 } else { 100 });
            let share = if k < 3 { WHOLE / 3 } else { WHOLE };
            s.shares().set_cell(k, k.max(2), share, Vec::new());
        }
        (0..6).for_each(|k| _ = s.place(k));
        let seen = side(&mut s, 4, &[(0, 0); 6], 0, (0, 4000));
        // Woken on CPU 0, and on CPU 3, whatever their set.
        for waker in [0, 3] {
            let habits = [(SLICE_NS / 2, SLICE_NS / 3); 6];
            let seen = side(&mut s, 4, &habits, waker, (4000, 8000));
            for (k, on) in seen.on.iter().enumerate() {
                assert_eq!(on & if k < 3 { 0b0011 } else { 0b1100 }, 0, "{k}");
            }
        }
        for (k, due) in [2.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0, 0.5, 0.5, 1.0]
            .iter()
            .enumerate()
        {
            assert!(seen.got[k] >= 0.95 * due, "{k}: {:?}", seen.got);
            let set = if k < 3 { 0b1100 } else { 0b0011 };
            assert_eq!(seen.on[k] & !set, 0, "{k}");
        }
    }

    /// CPUs that had nothing to run for long are neither ahead nor behind
    /// when work comes: cells do not go about to make up for it, and each
    /// gets its due at once.
    #[test]
    fn time_without_work_does_not_count() {
        let mut s = roots(4, [100, 100]);
        side(&mut s, 4, &[(0, 0); 2], 0, (0, 1000));
        for k in 2..8 {
            s.shares().set_domain(k, 100);
            s.shares().set_cell(k, k, WHOLE, Vec::new());
            s.place(k);
        }
        let seen = side(&mut s, 4, &[(0, 0); 8], 0, (1000, 1100));
        assert!(least(&seen.got) >= 0.45, "{:?}", seen.got);
        assert!(seen.moves.iter().sum::<u32>() <= 8, "{:?}", seen.moves);
    }

    /// A CPU whose own cells are gone, and that takes one that waits for
    /// another, has no weight to go by: its clock stays.
    #[test]
    fn a_clock_without_weights_stays() {
        let mut s = roots(2, [100, 100, 100, 100]);
        for now in 1..=2 {
            let k = s.next(0, now).expect("its own");
            s.charge(0, k, SLICE_NS, now);
            s.sleep(k, 1 << 60);
        }
        let before = s.shares().clocks[0].vtime;
        let k = s.next(0, 3).expect("the other's");
        s.charge(0, k, SLICE_NS, 4);
        assert_eq!(s.shares().clocks[0].load, 0);
        assert_eq!(s.shares().clocks[0].vtime, before);
        s.requeue(0, k);
        assert_ne!(s.shares().clocks[0].load, 0);
    }

    /// The CPU of a heavy cell falls behind for good, but never by so much
    /// that it seems ahead: the others go on taking turns.
    #[test]
    fn a_lag_does_not_go_round() {
        let mut s = roots(4, [10_000, 100, 100, 100, 100]);
        let seen = side(&mut s, 4, &[(0, 0); 5], 0, (0, 100));
        let heavy = seen.on[0].trailing_zeros() as usize;
        let clocks = &mut s.shares().clocks;
        let most = clocks.iter().map(Clock::pace).reduce(later).expect("four");
        clocks[heavy].set_pace(most.wrapping_sub((1 << 63) - (1 << 40)));
        let seen = side(&mut s, 4, &[(0, 0); 5], 0, (100, 4100));
        assert!(least(&seen.got[1..]) >= 0.95 * 0.75, "{:?}", seen.got);
    }

    /// A heavy cell that a cap holds weighs nothing: the others share all
    /// that it does not use.
    #[test]
    fn a_cell_that_a_cap_holds_does_not_weigh() {
        for (cap, others) in (6..=17).flat_map(|cap| [5, 6, 7].map(|n| (cap, n))) {
            let mut s = roots(4, [10_000].into_iter().chain(vec![100; others]));
            s.shares().set_cap(1000, Some(PERIOD_NS * cap / 100), 0);
            s.shares().set_cell(0, 0, WHOLE, vec![1000]);
            let seen = side(&mut s, 4, &vec![(0, 0); others + 1], 0, (0, 4000));
            let cap = cap as f64 / 100.0;
            assert!(seen.got[0] <= cap + 0.01, "{cap}: {:?}", seen.got);
            let due = (4.0 - cap) / others as f64;
            assert!(least(&seen.got[1..]) >= 0.75 * due, "{cap}: {:?}", seen.got);
        }
    }

    /// Cells that sleep and wake as often as they can, on any CPU, do not
    /// drive about those that always have work: these seldom change CPU.
    #[test]
    fn sleepers_do_not_drive_others_about() {
        for (run, nap) in [(10_000, 10_000), (1_000_000, 1000), (9_900_000, 1000)] {
            for sleepers in [1, 3, 8] {
                let mut s = roots(4, vec![100; 8 + sleepers]);
                let habit = |k| if k < 8 { (0, 0) } else { (run, nap) };
                let habits: Vec<_> = (0..8 + sleepers).map(habit).collect();
                let seen = side(&mut s, 4, &habits, 0, (0, 1000));
                let moves = seen.moves[..8].iter().sum::<u32>();
                // Of 4,000 slices.
                assert!(moves <= 200, "{sleepers}, {run}: {moves}");
            }
        }
    }

    /// A cell whose threads run on several CPUs is in no queue: it counts
    /// once, where it was taken, and no cell that goes takes it along.
    #[test]
    fn a_cell_on_several_cpus_counts_once() {
        let mut s = roots(4, [10_000, 100, 100, 100, 100, 100]);
        let mut held: Vec<Option<u32>> = (0..4).map(|c| s.next(c, 0)).collect();
        let gang = held
            .iter()
            .position(|&k| k == Some(0))
            .expect("the heavy one");
        for turn in 1..200 {
            let now = turn * SLICE_NS;
            for (c, held) in held.iter_mut().enumerate() {
                if c == gang {
                    // Two CPUs run it.
                    s.charge(c, 0, SLICE_NS, now);
                    s.charge((c + 1) % 4, 0, SLICE_NS, now);
                } else {
                    let k = held.take().expect("work");
                    assert_ne!(k, 0);
                    s.requeue_charged(c, k, || (SLICE_NS, now));
                    *held = s.next(c, now);
                }
                parts_add_up(&mut s);
                assert_eq!(s.shares().cells[0].on, gang as u32);
            }
        }
    }

    /// Two cells that wake each other, as at the ends of a pipe, stay
    /// together on a CPU beside others that always have work.
    #[test]
    fn a_pair_that_wakes_each_other_stays_together() {
        let mut s = roots(4, [100; 6]);
        let mut now = 0;
        let mut held: Vec<Option<u32>> = (0..4).map(|c| s.next(c, 0)).collect();
        let mut on = [usize::MAX; 2];
        let mut moves = 0;
        for turn in 0..40_000 {
            let cpu = turn % 4;
            now += SLICE_NS / 40;
            if let Some(k) = held[cpu].take() {
                let i = k as usize;
                if k < 2 {
                    s.charge(cpu, k, SLICE_NS / 10, now);
                    s.wake(cpu, 1 - k, |_| ());
                    s.wait(k, k, None);
                    moves += u32::from(on[i] != cpu);
                    on[i] = cpu;
                } else {
                    s.requeue_charged(cpu, k, || (SLICE_NS / 10, now));
                }
            }
            held[cpu] = s.next(cpu, now);
        }
        assert!(moves <= 400, "{moves}");
    }

    /// Domain 0 has a cell with work on CPU 0, beside domain 1's, and one on
    /// CPU 1, beside domain 2's: its part there is a third of what runs. That
    /// one runs `slices` slices of `run` each, sleeps for `nap`, and so on.
    /// Returns the time it ran, the time from its wakes to its sleeps and
    /// all of it, in slices, and how many times it slept.
    fn comes_and_goes(slices: u32, run: u64, nap: u64) -> (f64, f64, f64, u32) {
        let mut s: Scheduler<u32, Fair> = Scheduler::fair(2);
        for (key, domain, share, cpu) in [
            (0, 0, WHOLE / 2, 0),
            (1, 1, WHOLE, 0),
            (2, 2, WHOLE, 1),
            (3, 0, WHOLE / 2, 1),
        ] {
            s.shares().set_cell(key, domain, share, Vec::new());
            s.push(cpu, key, key);
        }
        let mut ends = [(0, 0, None), (SLICE_NS / 7, 0, None)];
        let (mut got, mut active, mut woke, mut left, mut slept) = (0, 0, 0, slices, 0);
        loop {
            let cpu = usize::from(ends[1].0 < ends[0].0);
            let (now, ns, ran) = ends[cpu];
            if now > 40_000 * SLICE_NS {
                let of = |ns: u64| ns as f64 / SLICE_NS as f64;
                return (of(got), of(active), of(now), slept);
            }
            if ran == Some(3) {
                (got, left) = (got + ns, left - 1);
            }
            match ran {
                Some(3) if left == 0 => {
                    s.charge(cpu, 3, ns, now);
                    s.sleep(3, now + nap);
                    (active, left, slept) = (active + now - woke, slices, slept + 1);
                }
                Some(key) => {
                    s.charge(cpu, key, ns, now);
                    s.push(cpu, key, key);
                }
                None => {}
            }
            // It wakes on its own CPU.
            if cpu == 1 {
                s.wake_due(1, now, |_| woke = now);
            }
            let from = s.next_from(cpu).expect("each has work");
            assert_eq!(from, cpu);
            let next = s.take_by_weight(cpu, cpu..cpu + 1);
            let ns = if next == Some(3) { run } else { SLICE_NS };
            ends[cpu] = (now + ns, ns, next);
        }
    }

    /// A domain with work on one CPU gains nothing on another by letting a
    /// cell sleep and wake there, so that its part of that CPU goes to
    /// nothing and comes back: it is owed nothing for the time it slept, and
    /// what it ran ahead stays to be waited for.
    #[test]
    fn a_part_that_comes_and_goes_buys_nothing() {
        for nap in [20, 500] {
            let (got, active, _, slept) = comes_and_goes(20, SLICE_NS, nap * SLICE_NS);
            let most = active / 3.0 + 2.0 * f64::from(slept);
            assert!(
                slept > 50 && got <= most,
                "{nap}: {got} of {active}, {slept}"
            );
        }
        for nap in [SLICE_NS / 2, SLICE_NS, 3 * SLICE_NS] {
            let (got, _, all, _) = comes_and_goes(1, 5 * SLICE_NS, nap);
            assert!(got <= 1.02 * all / 3.0, "{nap}: {got} of {all}");
        }
    }

    /// A heavy root ends beside others that always have work: the clock goes
    /// by the weights left, and each gets its part of what comes after, within
    /// two slices.
    #[test]
    fn a_clock_goes_by_the_weights_left() {
        let weights = [2u32, 12, 35, 98, 20, 2];
        let heavy = weights.len() as u32;
        let mut s: Scheduler<u32, Fair> = Scheduler::fair(1);
        for (k, &weight) in (0..).zip(weights.iter().chain(&[10_000])) {
            s.shares().set_domain(k, weight);
            s.shares().set_cell(k, k, WHOLE, Vec::new());
            s.place(k);
        }
        let mut now = 0;
        let mut turn = |s: &mut Scheduler<u32, Fair>, back: bool| {
            let k = s.next(0, now).expect("work");
            now += SLICE_NS;
            if back || k != heavy {
                s.requeue_charged(0, k, || (SLICE_NS, now));
            }
            k
        };
        (0..300).for_each(|_| _ = turn(&mut s, true));
        while turn(&mut s, false) != heavy {}
        s.shares().retain(|k| k != heavy);
        let mut got = [0u32; 6];
        for slices in 1..=5000 {
            got[turn(&mut s, true) as usize] += 1;
            for (&got, &weight) in got.iter().zip(&weights) {
                let due = f64::from(slices * weight) / 169.0;
                assert!((f64::from(got) - due).abs() <= 2.0, "{got} of {due}");
            }
        }
        parts_add_up(&mut s);
    }

    /// A cap holds for the machine, however many CPUs its cells run on.
    #[test]
    fn a_cap_is_one_for_all_cpus() {
        const CAP: u64 = PERIOD_NS / 2;
        let cpus = 4;
        let mut s: Scheduler<u32, Fair> = Scheduler::fair(cpus);
        s.shares().set_cap(1000, Some(CAP), 0);
        for k in 0..8 {
            s.shares().set_cell(
                k,
                k % 2,
                WHOLE / 4,
                if k % 2 == 0 { vec![1000] } else { Vec::new() },
            );
            s.place(k);
        }
        let (periods, mut got) = (40, 0);
        for round in 0..periods * PERIOD_NS / SLICE_NS {
            let now = round * SLICE_NS;
            let ran: Vec<_> = (0..cpus).map(|c| s.next(c, now)).collect();
            for (c, k) in ran.into_iter().enumerate() {
                let Some(k) = k else { continue };
                got += u64::from(k % 2 == 0) * SLICE_NS;
                s.requeue_charged(c, k, || (SLICE_NS, now + SLICE_NS));
            }
        }
        let most = periods * CAP + cpus as u64 * SLICE_NS;
        assert!((most * 9 / 10..=most).contains(&got), "{got} of {most}");
    }
}
