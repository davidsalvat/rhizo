//! Scheduling of cells: a run queue per CPU, a sleep list (design decision
//! D1 of `add-scheduler`, D2 of `add-smp-scheduling`) and a waiting set
//! (design D3 of `add-sockets-and-poll`); and the cells running on several
//! CPUs at once ([`Gangs`], design D1 of `add-parallel-threads`); and which
//! idle CPU keeps a timer ([`IdleTimer`], design D1 of `add-tickless-idle`);
//! and how domains and cells share the CPUs by weight, within caps
//! ([`fair`], design D23 of `add-cell-hierarchy`); and which CPUs each
//! domain may run on ([`Sets`], design D17 there); and the cells that walks
//! over a subtree stopped ([`Stopped`], design D3 of `tree-in-parts`); and
//! how long cells run between two passes of their bytes to the host
//! ([`Pace`], design D6 of `publish-ports`); and
//! the CPU time of the cells asked about ([`Counts`], design D2 of
//! `show-cell-usage`).
//!
//! The scheduler never reads a clock and never asks which CPU runs it:
//! every operation that depends on time takes `now` in nanoseconds, and
//! every operation of a CPU takes its number, so its behavior is a pure
//! function of the calls made and is tested on the host, including the
//! interleavings of several CPUs.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec::Vec;

mod counts;
pub mod fair;
mod gangs;
mod idle;
mod pace;
mod sets;
mod stopped;
pub use counts::{Count, Counts, KEEP_NS};
pub use fair::{Fair, Share};
pub use gangs::Gangs;
pub use idle::IdleTimer;
pub use pace::{ASKS_NS, PASS_NS, Pace, Turn, steps};
pub use sets::Sets;
pub use stopped::Stopped;

/// Length of a time slice: how long a cell runs before it is preempted.
pub const SLICE_NS: u64 = 10_000_000;

/// Most of the time before a slice that counts as part of it: putting the
/// last cell back and taking the next takes under 5 us on hardware, and what
/// the host does for itself between two slices must not weigh on a cell
/// (design D2 of `charge-slices-whole`).
pub const GAP_NS: u64 = 20_000;

/// When a slice taken at `now` starts for its cell's account, on a CPU where
/// the last one counted ended at `ended`: there, but at most [`GAP_NS`] ago.
pub fn slice_start(ended: u64, now: u64) -> u64 {
    ended.max(now.saturating_sub(GAP_NS)).min(now)
}

/// What the scheduler knows an entry by: a key unique among its entries
/// (a cell's identifier), read once as the entry is added and kept next to
/// it, so finding an entry compares keys and never reads an entry (design
/// D4 of `host-ops-per-cell`).
pub trait Keyed {
    fn key(&self) -> u32;
}

/// Runnable entries of one CPU: `(arrival, key, entry)`.
type Queue<T> = VecDeque<(u64, u32, T)>;

/// Sleeping entries: `(wake, order, key, entry)`; an entry removed from
/// the middle leaves a hole (`None`) that keeps its place until the next
/// compaction, and neither end is ever a hole.
type Sleepers<T> = VecDeque<(u64, u32, u32, Option<T>)>;

/// Where an entry was put: 12 bytes, as there are up to four for each
/// sleeper.
#[derive(Debug, Clone, Copy, Default)]
#[repr(C, packed(4))]
struct Hint {
    /// Its wake time, or its arrival number in a queue.
    at: u64,
    /// Its number among sleepers, or [`QUEUED`] and its queue's CPU.
    order: u32,
}

/// The first [`Hint::order`] of queued entries, one for each of 64 CPUs;
/// sleepers are numbered below.
const QUEUED: u32 = u32::MAX - 63;

/// Bits of [`Scheduler::takers`]: entries share by weight; the CPU time of
/// some is counted.
const SHARE: u8 = 1;
const COUNT: u8 = 2;

/// Where to find an entry by its key without searching (design D2 of
/// `heap-caches-cell-index`): at the slot of the key's low bits, where the
/// last entry with such a key was put, which a binary search then finds,
/// however many sleepers share its wake time (cells asleep for good, forks
/// of a sleeping cell). Written as an entry goes to sleep, and for the
/// queued ones only once lookups walked past enough of them to pay for it
/// ([`walked`](Self::walked)), so that queueing costs nothing. Never written
/// as entries move, so a slot may be stale (the entry left, or another key
/// took the slot): a lookup checks the key it finds there, and searches
/// when it is not the right one. At least as many slots as sleepers, a
/// power of two.
#[derive(Debug, Clone, Default)]
struct Hints {
    slots: Vec<Hint>,
    /// Queued entries lookups walked past since the last time where they
    /// are was noted.
    passed: usize,
}

impl Hints {
    #[inline(always)]
    fn set(&mut self, key: u32, at: u64, order: u32) {
        let slot = key as usize & self.slots.len().wrapping_sub(1);
        if let Some(h) = self.slots.get_mut(slot) {
            *h = Hint { at, order };
        }
    }

    #[inline(always)]
    fn get(&self, key: u32) -> Option<Hint> {
        let slot = key as usize & self.slots.len().wrapping_sub(1);
        self.slots.get(slot).copied()
    }

    /// A lookup walked past `passed` queued entries. Once lookups passed
    /// four times as many as there are entries, about what it costs, notes
    /// where every queued entry is, in more slots if there are fewer than
    /// entries. Without memory for those, it keeps the ones it has.
    fn walked<T>(&mut self, passed: usize, queues: &[Queue<T>], sleeping: &Sleepers<T>) {
        self.passed += passed;
        let entries = sleeping.len() + queues.iter().map(Queue::len).sum::<usize>();
        if self.passed <= 4 * entries {
            return;
        }
        self.passed = 0;
        let mut more = Vec::new();
        let slots = entries.next_power_of_two();
        if slots > self.slots.len() && more.try_reserve_exact(slots).is_ok() {
            more.resize(slots, Hint::default());
            self.slots = more;
            for &(wake, order, key, ref entry) in sleeping {
                if entry.is_some() {
                    self.set(key, wake, order);
                }
            }
        }
        for (cpu, queue) in queues.iter().enumerate().take(64) {
            for &(arrival, key, _) in queue {
                self.set(key, arrival, QUEUED + cpu as u32);
            }
        }
    }
}

/// Where a lookup by key found an entry: its index there.
enum Place {
    Asleep(usize),
    Queued(usize, usize),
}

/// The CPU and index of the queued entry known by `key`, by looking at each,
/// and how many it passed.
fn walk<T>(queues: &[Queue<T>], key: u32) -> Option<(usize, usize, usize)> {
    let mut passed = 0;
    for (cpu, queue) in queues.iter().enumerate() {
        let at = queue.iter().position(|e| {
            looked();
            e.1 == key
        });
        if let Some(i) = at {
            return Some((cpu, i, passed + i));
        }
        passed += queue.len();
    }
    None
}

/// Counts an entry a lookup by key looked at, in tests.
#[inline(always)]
fn looked() {
    #[cfg(test)]
    tests::LOOKS.set(tests::LOOKS.get() + 1);
}

/// Runnable entries in one queue per CPU, and sleeping ones by wake time.
///
/// Every runnable entry carries the order in which it became runnable, so
/// the scheduler knows which one has waited longest across all queues:
/// - a CPU takes the first entry of its own queue, or, when its queue is
///   empty, the entry that has waited longest in the others (stealing);
/// - [`next_oldest`](Self::next_oldest) takes the one that has waited
///   longest of all, which is plain round robin over every queue (one CPU
///   stepping through every cell, as with a single queue).
///
/// With one CPU there is one queue and both are the round robin of a single
/// run queue.
///
/// `F` says how entries share the CPUs: `()`, the round robin above, costs
/// nothing; with [`Fair`] ([`Scheduler::fair`]) a CPU takes from the queue
/// it chose the entry owed the most CPU time by weight, and an entry whose
/// subtree used its CPU cap sleeps until the cap's period ends.
///
/// With exclusive CPU sets ([`set_sets`](Self::set_sets)), an entry joins
/// only the queues of the CPUs it may run on, and a CPU takes, steals and
/// balances only among the queues of its class: sets restrict where, the
/// share decides who among the entries allowed there.
#[derive(Debug, Clone)]
pub struct Scheduler<T, F = ()> {
    /// Per CPU: entries in arrival order, with their arrival number and key.
    queues: Vec<Queue<T>>,
    /// Arrival number of the next entry made runnable.
    arrivals: u64,
    /// Sorted by wake time, then by the number each was given as it was
    /// added, so equal times keep the order they were added in; with their
    /// key. A deque: the due ones leave from the front and a new deadline,
    /// most often the latest, joins at the back, neither moving the others
    /// (change `host-ops-per-cell`).
    sleeping: Sleepers<T>,
    /// Holes among the sleepers (design D3 of `tree-in-parts`).
    holes: usize,
    /// The number of the next entry put to sleep.
    order: u32,
    hints: Hints,
    /// By key (design D2 of `add-socket-wait-queues`), with their deadline
    /// if any.
    waiting: BTreeMap<u32, (Option<u64>, T)>,
    /// The deadlines of waiting entries, earliest first, with their key.
    deadlines: BTreeSet<(u64, u32)>,
    /// How entries share the CPUs (design D23 of `add-cell-hierarchy`).
    share: F,
    /// Who takes the length of each slice: [`SHARE`] and [`COUNT`], in one
    /// word so that a slice nobody takes costs one test (design D2 of
    /// `show-cell-usage`).
    takers: u8,
    counts: Option<Counts>,
    /// Counts that stopped, until the caller frees them.
    stopped: Option<Counts>,
    /// Which CPUs each entry may run on (design D17 there); `None`: all.
    sets: Option<Sets>,
}

impl<T: Keyed> Scheduler<T> {
    /// An empty scheduler for `cpus` CPUs (at least one), round robin.
    pub fn new(cpus: usize) -> Self {
        Self::with(cpus)
    }
}

impl<T: Keyed> Scheduler<T, Fair> {
    /// An empty scheduler for `cpus` CPUs (at least one) whose entries
    /// share the CPUs by weight.
    pub fn fair(cpus: usize) -> Self {
        Self::with(cpus)
    }
}

impl<T: Keyed> Scheduler<T, Option<Fair>> {
    /// An empty scheduler for `cpus` CPUs (at least one), round robin until
    /// a [`Fair`] is put in its [`shares`](Self::shares).
    pub fn switchable(cpus: usize) -> Self {
        Self::with(cpus)
    }
}

impl<T: Keyed, F: Share> Scheduler<T, F> {
    /// The weights and caps, to set when the tree changes. Another share
    /// is put in by [`set_shares`](Self::set_shares).
    pub fn shares(&mut self) -> &mut F {
        &mut self.share
    }

    /// Entries share the CPUs as `share` says from now on.
    pub fn set_shares(&mut self, share: F) {
        self.share = share;
        self.takers &= !SHARE;
        self.takers |= if self.share.by_weight() { SHARE } else { 0 };
    }

    /// Whether [`charge`](Self::charge) has anyone to tell: entries share by
    /// weight, or the CPU time of some is counted.
    #[inline(always)]
    pub fn takes_slices(&self) -> bool {
        self.takers != 0
    }

    /// A question at `now` about the CPU time of the entry known by `key`:
    /// what its slices took since the first one, `None` if this is it. The
    /// count, of all entries asked about, goes on for [`KEEP_NS`] after the
    /// last question. An entry not counted yet takes memory; `room`: the
    /// caller found some. Without it, its time stays unknown.
    pub fn count(&mut self, key: u32, now: u64, room: bool) -> Option<Count> {
        self.stop_counts(now);
        if self.counts.is_none() && !room {
            return None;
        }
        self.takers |= COUNT;
        let counts = self.counts.get_or_insert_with(|| Counts::new(now));
        counts.ask(key, now, room)
    }

    /// A question at `now` about what somebody else keeps of the counts:
    /// when they started, if they go on, which tells whether they are the
    /// same.
    pub fn counting(&mut self, now: u64) -> Option<u64> {
        self.stop_counts(now);
        let counts = self.counts.as_mut()?;
        counts.asked(now);
        Some(counts.start)
    }

    /// When the counts that go on started.
    pub fn counts_start(&self) -> Option<u64> {
        self.counts.as_ref().map(|c| c.start)
    }

    /// From `now` on counts the entry known by `key` too, which nobody asks
    /// about yet, if the counts that started at `start` go on: whether they
    /// do.
    pub fn count_on(&mut self, key: u32, now: u64, start: u64) -> bool {
        let counts = self.counts.as_mut().filter(|c| c.start == start);
        counts.is_some_and(|c| {
            c.add_entry(key, now);
            true
        })
    }

    /// The entry known by `key` ended: takes its count out.
    pub fn uncount(&mut self, key: u32) -> Option<Count> {
        self.counts.as_mut()?.remove(key)
    }

    /// Counts that stopped, for the caller to free where it holds no lock.
    pub fn stopped_counts(&mut self) -> Option<Counts> {
        self.stopped.take()
    }

    /// Moves the counts aside if nobody asked for long, and the last ones
    /// are gone.
    fn stop_counts(&mut self, now: u64) {
        if self.stopped.is_none() && self.counts.as_ref().is_some_and(|c| c.is_over(now)) {
            self.stopped = self.counts.take();
            self.takers &= !COUNT;
        }
    }

    /// Counts the slice of `ns` the entry known by `key` ran until `now`.
    #[cold]
    #[inline(never)]
    fn count_slice(&mut self, key: u32, ns: u64, now: u64) {
        self.stop_counts(now);
        if let Some(counts) = &mut self.counts {
            counts.add(key, ns);
        }
    }

    /// Charges `ns` of CPU time on `cpu`, ending at `now`, to the entry
    /// known by `key`, which just ran there: to call before it is put
    /// back. Entries of a subtree that used its cap sleep until the cap's
    /// period ends, the ones in queues at once and this one when it is put
    /// back.
    pub fn charge(&mut self, cpu: usize, key: u32, ns: u64, now: u64) {
        if self.takers & COUNT != 0 {
            self.count_slice(key, ns, now);
        }
        self.charge_share(cpu, key, ns, now);
    }

    /// [`charge`](Self::charge) for work the kernel did on `cpu` for an entry,
    /// wherever that is: one in a queue keeps its place among its domain's
    /// until it ran. It is no slice, however long it took.
    pub fn charge_work(&mut self, cpu: usize, key: u32, ns: u64, now: u64) {
        if self.takers & COUNT != 0 {
            self.count_slice(key, ns, now);
        }
        self.refresh();
        if self.share.charge_work(cpu, key, ns, now) {
            self.hold_spent();
        }
    }

    fn charge_share(&mut self, cpu: usize, key: u32, ns: u64, now: u64) {
        self.refresh();
        if self.share.charge(cpu, key, ns, now) {
            self.hold_spent();
        }
    }

    #[cold]
    fn hold_spent(&mut self) {
        while let Some(node) = self.share.spent() {
            self.hold(node);
        }
    }

    /// Moves the queued entries under `node`'s used-up cap to sleep.
    #[cold]
    fn hold(&mut self, node: u32) {
        for cpu in 0..self.queues.len() {
            let mut i = 0;
            while i < self.queues[cpu].len() {
                let key = self.queues[cpu][i].1;
                if self.share.under(key, node) {
                    let until = self.share.held(key).unwrap_or(0);
                    let entry = self.queues[cpu].remove(i);
                    self.share.dequeued(cpu, key);
                    if let Some((_, _, entry)) = entry {
                        self.sleep(entry, until);
                    }
                } else {
                    i += 1;
                }
            }
        }
    }

    /// After caps changed: entries asleep until the end of a stop that now
    /// ends sooner look again, onto CPU 0's queue or back to sleep.
    pub fn unhold(&mut self) {
        while let Some(until) = self.share.sooner() {
            let first = |s: &Self| s.sleeping.partition_point(|e| e.0 < until);
            // One that sleeps again goes before these, or after them all.
            for _ in first(self)..self.sleeping.partition_point(|e| e.0 <= until) {
                let Some((_, _, key, entry)) = self.sleeping.remove(first(self)) else {
                    break;
                };
                match entry {
                    Some(entry) => self.push(0, key, entry),
                    None => self.holes -= 1,
                }
            }
        }
    }

    /// Tells the share what is queued if its weights changed.
    #[inline]
    fn refresh(&mut self) {
        if self.share.dirty() {
            self.relearn();
        }
    }

    #[cold]
    fn relearn(&mut self) {
        let queued = self.queues.iter().enumerate();
        let entries = queued.flat_map(|(c, q)| q.iter().map(move |e| (c, e.0, e.1)));
        self.share.rebuild(entries);
    }
}

impl<T: Keyed, F: Share> Scheduler<T, F> {
    /// How many entries fit in any one CPU's queue, and asleep, without
    /// more memory.
    pub fn room_for(&self) -> usize {
        let queues = self.queues.iter().map(VecDeque::capacity);
        let asleep = self.sleeping.capacity() / 2;
        let least = queues.chain([asleep, self.hints.slots.len()]);
        least.min().unwrap_or(0)
    }

    /// Room for `n` entries in all in one of the scheduler's tables, by
    /// number: any CPU's queue, or the sleepers' two. `false` past the last:
    /// each may be long to copy, so a caller lets go of the lock in between.
    pub fn room(&mut self, room: &mut fair::Room, table: usize, n: usize) -> bool {
        if let Some(queue) = self.queues.get_mut(table) {
            room.deque(queue, n);
            return true;
        }
        match table - self.queues.len() {
            // Twice: as many holes as live sleepers before a compaction.
            0 => room.deque(&mut self.sleeping, 2 * n),
            1 if n > self.hints.slots.len() => {
                let most = (2 * n).next_power_of_two();
                let mut slots = Vec::new();
                room.vec(&mut slots, most);
                if room.take && !room.short {
                    slots.resize(most, Hint::default());
                    self.hints.slots = slots;
                    self.number_again();
                }
            }
            1 => {}
            _ => return false,
        }
        true
    }

    fn with(cpus: usize) -> Self {
        let cpus = cpus.max(1);
        let share = F::new(cpus);
        Self {
            queues: (0..cpus).map(|_| VecDeque::new()).collect(),
            arrivals: 0,
            sleeping: VecDeque::new(),
            holes: 0,
            order: 0,
            hints: Hints::default(),
            waiting: BTreeMap::new(),
            deadlines: BTreeSet::new(),
            takers: if share.by_weight() { SHARE } else { 0 },
            share,
            counts: None,
            stopped: None,
            sets: None,
        }
    }

    /// Restricts each entry to the CPUs `sets` gives it (`None`: every
    /// CPU), and moves each queued entry a CPU no longer allowed to it holds
    /// to the shortest queue it may join. An entry running elsewhere moves
    /// when it is put back.
    pub fn set_sets(&mut self, sets: Option<Sets>) {
        self.sets = sets;
        self.refit();
    }

    /// The exclusive CPU sets, if any, to be told what changed.
    pub fn sets_mut(&mut self) -> Option<&mut Sets> {
        self.sets.as_mut()
    }

    /// Moves each queued entry a CPU no longer allowed to it holds to the
    /// shortest queue it may join, after its set changed.
    pub fn refit(&mut self) {
        for cpu in 0..self.queues.len() {
            let mut i = 0;
            while i < self.queues[cpu].len() {
                let key = self.queues[cpu][i].1;
                if self.allowed(key) & 1 << cpu == 0 {
                    if let Some((_, key, entry)) = self.queues[cpu].remove(i) {
                        self.share.dequeued(cpu, key);
                        let to = self.shortest_in(self.allowed(key));
                        let arrival = self.arrivals;
                        self.queue(to, key, entry);
                        self.share.queued(to, key, arrival);
                    }
                } else {
                    i += 1;
                }
            }
        }
    }

    /// Whether a used-up cap holds the entry known by `key`, wherever it is:
    /// one running on several CPUs is in no queue, and takes no more of them.
    pub fn held(&self, key: u32) -> bool {
        self.share.held(key).is_some()
    }

    /// The exclusive CPU sets, if any.
    pub fn sets(&self) -> Option<&Sets> {
        self.sets.as_ref()
    }

    /// The CPUs the entry known by `key` may run on (bit `n` for CPU `n`).
    pub fn allowed(&self, key: u32) -> u64 {
        self.sets.as_ref().map_or(u64::MAX, |s| s.allowed(key))
    }

    /// The CPUs whose queues `cpu` takes from: its class.
    pub fn peers(&self, cpu: usize) -> u64 {
        self.sets.as_ref().map_or(u64::MAX, |s| s.peers(cpu))
    }

    /// Of the CPUs `idle`, the ones to wake: in each class with queued
    /// entries, its lowest idle CPU, if any (`taker`, about to take an
    /// entry of its class, leaves one fewer there).
    pub fn wanting(&self, idle: u64, taker: Option<usize>) -> u64 {
        let (mut wake, mut seen) = (0, 0u64);
        for cpu in 0..self.queues.len() {
            if seen & 1 << cpu != 0 {
                continue;
            }
            let class = self.peers(cpu);
            seen |= class;
            let mine = |c: &usize| class & 1 << c != 0;
            let queued: usize = (0..self.queues.len())
                .filter(mine)
                .map(|c| self.queues[c].len())
                .sum();
            let taken = usize::from(taker.as_ref().is_some_and(mine));
            let free = idle & class;
            if queued > taken && free != 0 {
                wake |= free & free.wrapping_neg();
            }
        }
        wake
    }

    /// Where an entry known by `key`, made runnable by `cpu`, goes: `cpu`'s
    /// queue if it may run there, else the shortest it may join.
    #[inline(never)]
    fn fit(&self, cpu: usize, key: u32) -> usize {
        let allowed = self.allowed(key);
        if allowed & 1 << cpu != 0 {
            cpu
        } else {
            self.shortest_in(allowed)
        }
    }

    /// Puts `entry`, known by `key`, at the end of `cpu`'s queue, with one
    /// test of how entries share: by weight, one a cap holds sleeps until its
    /// period ends.
    #[inline(always)]
    fn push(&mut self, cpu: usize, key: u32, entry: T) {
        if self.share.by_weight() {
            return self.push_by_weight(cpu, key, entry);
        }
        let cpu = match self.sets {
            Some(_) => self.fit(cpu, key),
            None => cpu,
        };
        self.queue(cpu, key, entry);
    }

    /// [`push`](Self::push) while entries share by weight: on another CPU if
    /// it would wait behind much more there.
    #[inline(never)]
    fn push_by_weight(&mut self, cpu: usize, key: u32, entry: T) {
        self.refresh();
        let allowed = self.allowed(key);
        let stays = self.queues[cpu].is_empty() && allowed & 1 << cpu != 0;
        let cpu = match self.share.spreads(cpu, key) {
            _ if stays => cpu,
            true => self.share.after(cpu, key, allowed).0,
            false => self.fit(cpu, key),
        };
        self.enqueue(cpu, key, entry);
    }

    /// Puts `entry` at the end of `cpu`'s queue, or to sleep until its cap's
    /// period ends (only while entries share by weight: the share learns
    /// what is queued).
    fn enqueue(&mut self, cpu: usize, key: u32, entry: T) {
        if let Some(until) = self.share.held(key) {
            return self.sleep(entry, until);
        }
        let arrival = self.arrivals;
        self.queue(cpu, key, entry);
        self.share.queued(cpu, key, arrival);
    }

    /// Puts `entry` at the end of `cpu`'s queue.
    #[inline(always)]
    fn queue(&mut self, cpu: usize, key: u32, entry: T) {
        self.queues[cpu].push_back((self.arrivals, key, entry));
        self.arrivals += 1;
    }

    /// Takes, of the entries in the queues of CPUs `queues`, the one owed
    /// the most CPU time by weight, for `cpu` to run.
    fn take_by_weight(&mut self, cpu: usize, queues: core::ops::Range<usize>) -> Option<T> {
        self.refresh();
        let (from, arrival) = self.share.pick(cpu, queues)?;
        // A queue is in arrival order: entries join only at its end.
        // Most often the first: equal shares take turns.
        let queue = &mut self.queues[from];
        if queue.front().is_some_and(|e| e.0 == arrival) {
            return queue.pop_front().map(|(_, _, e)| e);
        }
        let at = queue.binary_search_by_key(&arrival, |e| e.0).ok()?;
        queue.remove(at).map(|(_, _, e)| e)
    }

    /// The CPU with the shortest queue (the lowest number on ties).
    fn shortest(&self) -> usize {
        (0..self.queues.len())
            .min_by_key(|&c| self.queues[c].len())
            .unwrap_or(0)
    }

    /// Of the CPUs `mask`, the one with the shortest queue (the lowest
    /// number on ties).
    fn shortest_in(&self, mask: u64) -> usize {
        (0..self.queues.len())
            .filter(|&c| mask & 1 << c != 0)
            .min_by_key(|&c| self.queues[c].len())
            .unwrap_or(0)
    }

    /// Makes a new entry runnable on the CPU with the shortest queue;
    /// returns that CPU.
    #[inline(always)]
    pub fn place(&mut self, entry: T) -> usize {
        let key = entry.key();
        if self.share.by_weight() {
            self.refresh();
            let allowed = self.allowed(key);
            let cpu = match self.share.spreads(0, key) {
                true => self.share.lightest(allowed),
                false => self.shortest_in(allowed),
            };
            self.enqueue(cpu, key, entry);
            return cpu;
        }
        let cpu = match self.sets {
            Some(_) => self.shortest_in(self.allowed(key)),
            None => self.shortest(),
        };
        self.queue(cpu, key, entry);
        cpu
    }

    /// Makes `entry`, which just ran on `cpu`, runnable again: at the end of
    /// `cpu`'s queue, unless that queue would hold more than one entry more
    /// than the shortest; then at the end of the shortest. Returns the CPU
    /// whose queue it joined.
    #[inline(always)]
    pub fn requeue(&mut self, cpu: usize, entry: T) -> usize {
        let key = entry.key();
        if self.share.by_weight() {
            self.refresh();
            return self.back_by_weight(cpu, key, entry);
        }
        let cpu = self.back_to(cpu, key);
        self.queue(cpu, key, entry);
        cpu
    }

    /// [`requeue`](Self::requeue) after [`charge`](Self::charge): the slice
    /// `entry` just ran, whose length and end `slice` gives, asked
    /// only if somebody takes it ([`takes_slices`](Self::takes_slices)).
    /// One test of how they share for both.
    pub fn requeue_charged(
        &mut self,
        cpu: usize,
        entry: T,
        slice: impl FnOnce() -> (u64, u64),
    ) -> usize {
        let key = entry.key();
        debug_assert_eq!(self.takers & SHARE != 0, self.share.by_weight());
        if self.takers != 0 {
            return self.requeue_by_weight(cpu, key, entry, slice());
        }
        let to = self.back_to(cpu, key);
        self.queue(to, key, entry);
        to
    }

    /// [`requeue_charged`](Self::requeue_charged) while somebody takes the
    /// slices: charged and queued in one call to the share when no cap
    /// counts the entry.
    #[inline(never)]
    fn requeue_by_weight(
        &mut self,
        cpu: usize,
        key: u32,
        entry: T,
        (ns, now): (u64, u64),
    ) -> usize {
        if self.takers & COUNT != 0 {
            self.count_slice(key, ns, now);
            if !self.share.by_weight() {
                let to = self.back_to(cpu, key);
                self.queue(to, key, entry);
                return to;
            }
        }
        self.refresh();
        let (allowed, arrival) = (self.allowed(key), self.arrivals);
        if self.share.put_back(cpu, key, ns, allowed, arrival) {
            self.queue(cpu, key, entry);
            return cpu;
        }
        self.look_by_weight(cpu, key, entry, (ns, now))
    }

    /// [`requeue_by_weight`](Self::requeue_by_weight) of an entry that may go
    /// to another CPU, that a cap counts or whose domain has work alone.
    #[cold]
    #[inline(never)]
    fn look_by_weight(&mut self, cpu: usize, key: u32, entry: T, (ns, now): (u64, u64)) -> usize {
        let stays = !self.share.spreads(cpu, key) && self.back_to(cpu, key) == cpu;
        if stays && self.share.stay(cpu, key, ns, self.arrivals) {
            self.queue(cpu, key, entry);
            return cpu;
        }
        self.charge_share(cpu, key, ns, now);
        self.back_by_weight(cpu, key, entry)
    }

    /// [`requeue`](Self::requeue) while entries share by weight.
    #[inline]
    fn back_by_weight(&mut self, cpu: usize, key: u32, entry: T) -> usize {
        let allowed = self.allowed(key);
        let (to, crowded) = match self.share.spreads(cpu, key) {
            true => self.share.after(cpu, key, allowed),
            false => (self.back_to(cpu, key), false),
        };
        self.enqueue(to, key, entry);
        if crowded {
            self.hand_over(cpu, allowed);
        }
        to
    }

    /// `cpu` has too much: one entry that waits there goes to the least
    /// loaded of the CPUs `allowed` to it ([`Share::hand_over`]).
    #[cold]
    #[inline(never)]
    fn hand_over(&mut self, cpu: usize, allowed: u64) {
        self.refresh();
        let arrival = self.arrivals;
        let Some((was, to)) = self.share.hand_over(cpu, allowed, arrival) else {
            return;
        };
        let at = self.queues[cpu].partition_point(|e| e.0 < was);
        let found = self.queues[cpu].remove(at);
        debug_assert!(found.as_ref().is_some_and(|e| e.0 == was));
        if let Some((_, key, entry)) = found {
            self.queue(to, key, entry);
        }
    }

    /// Where the entry known by `key`, which just ran on `cpu`, goes back:
    /// `cpu`'s queue, unless it holds more entries than the shortest (of
    /// those it may join, with sets).
    #[inline]
    fn back_to(&self, cpu: usize, key: u32) -> usize {
        if self.sets.is_some() {
            return self.back_within(cpu, key);
        }
        let shortest = self.shortest();
        if self.queues[cpu].len() > self.queues[shortest].len() {
            shortest
        } else {
            cpu
        }
    }

    /// [`back_to`](Self::back_to) with sets: among the queues the entry
    /// may join (not `cpu`'s if the sets changed while it ran).
    #[inline(never)]
    fn back_within(&self, cpu: usize, key: u32) -> usize {
        let allowed = self.allowed(key);
        let shortest = self.shortest_in(allowed);
        if allowed & 1 << cpu != 0 && self.queues[cpu].len() <= self.queues[shortest].len() {
            cpu
        } else {
            shortest
        }
    }

    /// Puts `entry` to sleep until `wake_at` (nanoseconds, same clock as
    /// `now`).
    pub fn sleep(&mut self, entry: T, wake_at: u64) {
        let key = entry.key();
        if self.sleeping.len() == self.sleeping.capacity() {
            // The room taken for the sleepers counts live ones: holes go
            // before the list grows.
            self.compact();
        }
        let at = self.sleeping.partition_point(|e| e.0 <= wake_at);
        // A hole right before its place, as an entry taken out and put back
        // at once leaves: it fills it, behind every sleeper that wakes at
        // that time, with nothing to shift.
        if let Some(e) = at.checked_sub(1).and_then(|i| self.sleeping.get_mut(i))
            && e.3.is_none()
        {
            (e.0, e.2, e.3) = (wake_at, key, Some(entry));
            self.holes -= 1;
            return self.hints.set(key, wake_at, e.1);
        }
        let order = self.order;
        self.sleeping.insert(at, (wake_at, order, key, Some(entry)));
        self.order = order + 1;
        if self.sleeping.len() > self.hints.slots.len() || self.order == QUEUED {
            return self.number_again();
        }
        self.hints.set(key, wake_at, order);
    }

    /// More sleepers than hints, or no number left: numbers the sleepers
    /// again in their order and notes where they are again, in twice as many
    /// slots as sleepers or more.
    #[cold]
    fn number_again(&mut self) {
        self.compact();
        if self.sleeping.len() > self.hints.slots.len() {
            let slots = (2 * self.sleeping.len()).next_power_of_two();
            self.hints.slots = alloc::vec![Hint::default(); slots];
        }
        for (e, order) in self.sleeping.iter_mut().zip(0..) {
            e.1 = order;
            self.hints.set(e.2, e.0, order);
        }
        self.order = self.sleeping.len() as u32;
    }

    /// Where the sleeping or queued entry known by `key` is, if its hint
    /// still tells it.
    fn hinted(&self, key: u32) -> Option<Place> {
        let Hint { at, order } = self.hints.get(key)?;
        if order >= QUEUED {
            let cpu = (order - QUEUED) as usize;
            let queue = self.queues.get(cpu)?;
            let i = queue.partition_point(|e| {
                looked();
                e.0 < at
            });
            return (queue.get(i)?.1 == key).then_some(Place::Queued(cpu, i));
        }
        let i = self.sleeping.partition_point(|e| {
            looked();
            (e.0, e.1) < (at, order)
        });
        let e = self.sleeping.get(i)?;
        (e.2 == key && e.3.is_some()).then_some(Place::Asleep(i))
    }

    /// Takes the sleeper at `i` out. From the middle it leaves a hole, so
    /// that nothing shifts (design D3 of `tree-in-parts`): holes at the
    /// ends go at once, and all of them once they are half the sleepers.
    fn take_sleeper(&mut self, i: usize) -> Option<(u64, T)> {
        let (wake, entry) = match i {
            0 => self.sleeping.pop_front().map(|e| (e.0, e.3))?,
            _ if i + 1 == self.sleeping.len() => self.sleeping.pop_back().map(|e| (e.0, e.3))?,
            _ => {
                let e = self.sleeping.get_mut(i)?;
                self.holes += 1;
                (e.0, e.3.take())
            }
        };
        self.trim();
        if 2 * self.holes > self.sleeping.len() {
            self.compact();
        }
        Some((wake, entry?))
    }

    /// Drops the holes at either end of the sleepers.
    fn trim(&mut self) {
        while self.sleeping.front().is_some_and(|e| e.3.is_none()) {
            self.sleeping.pop_front();
            self.holes -= 1;
        }
        while self.sleeping.back().is_some_and(|e| e.3.is_none()) {
            self.sleeping.pop_back();
            self.holes -= 1;
        }
    }

    /// Drops every hole, the sleepers keeping their order: one pass over
    /// the list per half of it removed (130 to 330 µs at 65,000 sleepers,
    /// host, loaded), simpler than a compaction in steps, which would have
    /// to keep the holes it passes sorted.
    fn compact(&mut self) {
        if self.holes > 0 {
            self.sleeping.retain(|e| e.3.is_some());
            self.holes = 0;
        }
    }

    /// Makes `entry`, known by `key` (unique among waiting entries), wait
    /// until [`wake`](Self::wake) names it or, if given, `deadline`
    /// (nanoseconds, same clock as `now`).
    pub fn wait(&mut self, key: u32, entry: T, deadline: Option<u64>) {
        if let Some(d) = deadline {
            self.deadlines.insert((d, key));
        }
        let old = self.waiting.insert(key, (deadline, entry));
        debug_assert!(old.is_none(), "key {key} already waits");
    }

    /// Makes the waiting entry known by `key` runnable on `cpu`'s queue,
    /// after `f` has seen it: something it may wait for happened. Returns
    /// whether such an entry waited.
    pub fn wake(&mut self, cpu: usize, key: u32, f: impl FnOnce(&mut T)) -> bool {
        let Some(mut entry) = self.take_waiting(key) else {
            return false;
        };
        f(&mut entry);
        self.push(cpu, key, entry);
        true
    }

    /// Removes the waiting entry known by `key`.
    fn take_waiting(&mut self, key: u32) -> Option<T> {
        let (deadline, entry) = self.waiting.remove(&key)?;
        if let Some(d) = deadline {
            self.deadlines.remove(&(d, key));
        }
        Some(entry)
    }

    /// Number of waiting entries.
    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }

    /// Shows `f` the entries that are not runnable, the least likely to
    /// run soon first, until it returns `false` (parking under memory
    /// pressure, design D4 of `park-idle-cells`): waiters without a
    /// deadline (the highest key first), then sleepers and waiters by
    /// their time, the furthest first.
    pub fn least_urgent(&mut self, mut f: impl FnMut(&mut T) -> bool) {
        for (deadline, entry) in self.waiting.values_mut().rev() {
            if deadline.is_none() && !f(entry) {
                return;
            }
        }
        let mut sleepers = self
            .sleeping
            .iter_mut()
            .rev()
            .filter(|e| e.3.is_some())
            .peekable();
        let mut deadlines = self.deadlines.iter().rev().peekable();
        loop {
            let entry = match (sleepers.peek(), deadlines.peek()) {
                (Some(s), Some(&&(d, _))) if s.0 >= d => sleepers.next().and_then(|s| s.3.as_mut()),
                (Some(_), None) => sleepers.next().and_then(|s| s.3.as_mut()),
                (_, Some(_)) => deadlines
                    .next()
                    .and_then(|(_, key)| self.waiting.get_mut(key))
                    .map(|w| &mut w.1),
                (None, None) => None,
            };
            if !entry.is_some_and(&mut f) {
                return;
            }
        }
    }

    /// Moves the sleepers and waiters whose time has come to the end of
    /// `cpu`'s queue (sleepers, then waiters, each in time order), after `f`
    /// has seen each: what
    /// [`next`](Self::next) does first, for a caller that wants to know
    /// when an entry became runnable.
    pub fn wake_due(&mut self, cpu: usize, now: u64, f: impl FnMut(&mut T)) {
        self.share.release(now);
        self.wake_sleepers(cpu, now, f);
    }

    /// [`wake_due`](Self::wake_due) but for the caps it lets run again.
    /// Inlined: it costs a switch two tests when nothing is due.
    #[inline(always)]
    fn wake_sleepers(&mut self, cpu: usize, now: u64, mut f: impl FnMut(&mut T)) {
        // The due ones are at the front: no search, nothing else moves (an
        // entry a cap still holds goes back to sleep, later than `now`).
        // No hole is ever first.
        while let Some((_, _, key, Some(mut entry))) = self.sleeping.pop_front_if(|e| e.0 <= now) {
            self.trim();
            f(&mut entry);
            self.push(cpu, key, entry);
        }
        while let Some(&(d, key)) = self.deadlines.first()
            && d <= now
        {
            if let Some(mut entry) = self.take_waiting(key) {
                f(&mut entry);
                self.push(cpu, key, entry);
            }
        }
    }

    /// The CPU whose queue's first entry has waited longest, skipping
    /// `except`, among the CPUs `within`.
    fn oldest(&self, except: Option<usize>, within: u64) -> Option<usize> {
        (0..self.queues.len())
            .filter(|&c| Some(c) != except && within & 1 << c != 0)
            .filter_map(|c| self.queues[c].front().map(|&(seq, _, _)| (seq, c)))
            .min()
            .map(|(_, c)| c)
    }

    /// Wakes the sleepers whose time has come (onto `cpu`'s queue) and
    /// returns the next entry for `cpu` to run: the first of its queue (by
    /// weight: the one owed the most CPU time), or else the one that has
    /// waited longest in another CPU's queue (by weight: the one there owed
    /// the most).
    #[inline(always)]
    pub fn next(&mut self, cpu: usize, now: u64) -> Option<T> {
        if self.share.by_weight() {
            return self.next_by_weight(cpu, now);
        }
        self.wake_sleepers(cpu, now, |_| {});
        let from = self.next_from(cpu)?;
        self.queues[from].pop_front().map(|(_, _, e)| e)
    }

    /// [`next`](Self::next) while entries share by weight.
    #[inline(always)]
    fn next_by_weight(&mut self, cpu: usize, now: u64) -> Option<T> {
        self.wake_due(cpu, now, |_| {});
        let Some(from) = self.next_from(cpu) else {
            self.nothing(cpu);
            return None;
        };
        self.take_by_weight(cpu, from..from + 1)
    }

    /// `cpu` finds nothing to run while entries share by weight.
    #[cold]
    fn nothing(&mut self, cpu: usize) {
        self.refresh();
        self.share.idle(cpu);
    }

    /// The queue `cpu` takes from: its own, or the one of its class whose
    /// first entry has waited longest.
    fn next_from(&self, cpu: usize) -> Option<usize> {
        if self.queues[cpu].is_empty() {
            self.oldest(Some(cpu), self.peers(cpu))
        } else {
            Some(cpu)
        }
    }

    /// Wakes the sleepers whose time has come (onto CPU 0's queue) and
    /// returns the entry that has waited longest in any queue (by weight:
    /// the one owed the most CPU time in all of them). With sets, CPU 0
    /// stepping alone runs only what it may: [`next`](Self::next) for it.
    pub fn next_oldest(&mut self, now: u64) -> Option<T> {
        if self.sets.is_some() {
            return self.next(0, now);
        }
        if self.share.by_weight() {
            self.wake_due(0, now, |_| {});
            if !self.has_runnable() {
                self.nothing(0);
                return None;
            }
            return self.take_by_weight(0, 0..self.queues.len());
        }
        self.wake_sleepers(0, now, |_| {});
        let from = self.oldest(None, u64::MAX)?;
        self.queues[from].pop_front().map(|(_, _, e)| e)
    }

    /// Earliest wake-up time among sleepers and waiters with a deadline.
    pub fn next_wake(&self) -> Option<u64> {
        let waiter = self.deadlines.first().map(|&(d, _)| d);
        match (self.sleeping.front().map(|e| e.0), waiter) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Whether an entry `cpu` may take is queued.
    pub fn is_wanted(&self, cpu: usize) -> bool {
        let class = self.peers(cpu);
        let queues = self.queues.iter().enumerate();
        queues
            .filter(|(c, _)| class & 1 << c != 0)
            .any(|(_, q)| !q.is_empty())
    }

    /// How many times an entry joined a queue: between two reads, how many
    /// did.
    pub fn arrivals(&self) -> u64 {
        self.arrivals
    }

    /// Whether an entry is queued anywhere: [`runnable`](Self::runnable) is
    /// not 0, found at the first queue that holds one.
    #[inline]
    pub fn has_runnable(&self) -> bool {
        self.queues.iter().any(|q| !q.is_empty())
    }

    /// Number of runnable entries, in every queue.
    pub fn runnable(&self) -> usize {
        self.queues.iter().map(VecDeque::len).sum()
    }

    /// Removes the entry known by `key` (runnable, waiting or sleeping),
    /// with its wake time if it was sleeping (a waiting entry is returned
    /// as runnable: what it waits for is checked again when it runs).
    pub fn remove(&mut self, key: u32) -> Option<(T, Option<u64>)> {
        if let Some(Place::Asleep(i)) = self.hinted(key) {
            let (wake, entry) = self.take_sleeper(i)?;
            return Some((entry, Some(wake)));
        }
        if let Some(entry) = self.take_waiting(key).or_else(|| self.take(key)) {
            return Some((entry, None));
        }
        let i = self
            .sleeping
            .iter()
            .position(|e| e.2 == key && e.3.is_some())?;
        let (wake, entry) = self.take_sleeper(i)?;
        Some((entry, Some(wake)))
    }

    /// Removes the entry known by `key` if it is runnable, from whichever
    /// queue holds it, to run it before every other (a host waiting for
    /// that entry to pause, design D1 of `fix-node-pause`). `None` if it
    /// sleeps, waits or is unknown: a sleeper whose time has come is
    /// runnable only once [`wake_due`](Self::wake_due) has moved it.
    pub fn take(&mut self, key: u32) -> Option<T> {
        let (cpu, i) = match self.hinted(key) {
            Some(Place::Queued(cpu, i)) => (cpu, i),
            _ => {
                let (cpu, i, passed) = walk(&self.queues, key)?;
                self.hints.walked(passed, &self.queues, &self.sleeping);
                (cpu, i)
            }
        };
        self.share.dequeued(cpu, key);
        self.queues[cpu].remove(i).map(|(_, _, e)| e)
    }

    /// Removes some entry, if there is one (to empty the scheduler).
    pub fn pop(&mut self) -> Option<T> {
        if let Some(&key) = self.waiting.keys().next() {
            return self.take_waiting(key);
        }
        let cpu = self.queues.iter().position(|q| !q.is_empty());
        let queued = cpu.and_then(|c| {
            let e = self.queues[c].pop_front()?;
            self.share.dequeued(c, e.1);
            Some(e)
        });
        queued.map(|(_, _, e)| e).or_else(|| {
            let entry = self.sleeping.pop_back()?.3;
            self.trim();
            entry
        })
    }

    /// The entry known by `key` (runnable, waiting or sleeping).
    pub fn find(&mut self, key: u32) -> Option<&T> {
        self.find_mut(key).map(|e| &*e)
    }

    /// The entry known by `key` (runnable, waiting or sleeping), mutably.
    pub fn find_mut(&mut self, key: u32) -> Option<&mut T> {
        match self.hinted(key) {
            Some(Place::Asleep(i)) => return self.sleeping.get_mut(i)?.3.as_mut(),
            Some(Place::Queued(cpu, i)) => return self.queues[cpu].get_mut(i).map(|e| &mut e.2),
            None => {}
        }
        if let Some((_, e)) = self.waiting.get_mut(&key) {
            return Some(e);
        }
        if let Some((cpu, i, passed)) = walk(&self.queues, key) {
            self.hints.walked(passed, &self.queues, &self.sleeping);
            return self.queues[cpu].get_mut(i).map(|e| &mut e.2);
        }
        let mut asleep = self.sleeping.iter_mut();
        asleep.find(|e| e.2 == key && e.3.is_some())?.3.as_mut()
    }

    /// Number of entries, runnable, waiting and sleeping.
    pub fn len(&self) -> usize {
        self.runnable() + self.waiting.len() + self.sleeping.len() - self.holes
    }

    /// Whether there is no entry at all.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Address-space tags (ASIDs, PCIDs) for live cells: `1..=max`, tag 0 being
/// the kernel's. A tag is reused only after `free` (design decision D6).
#[derive(Debug, Clone)]
pub struct TagPool {
    /// One bit per tag; set = in use.
    used: Vec<u64>,
    max: u16,
    /// Next-fit hint, so a freed tag is not handed out again at once.
    next: u16,
}

impl TagPool {
    /// No tags: every cell gets 0.
    pub const NONE: Self = Self {
        used: Vec::new(),
        max: 0,
        next: 1,
    };

    /// Tags `1..=max` (`max` = 0: no tags, every cell gets 0).
    pub fn new(max: u16) -> Self {
        Self {
            used: alloc::vec![0; max as usize / 64 + 1],
            max,
            next: 1,
        }
    }

    /// A free tag, or `None` when all are in use (the caller then runs the
    /// cell untagged, flushing on every switch).
    pub fn alloc(&mut self) -> Option<u16> {
        if self.max == 0 {
            return None;
        }
        let tags = (self.next..=self.max).chain(1..self.next);
        for tag in tags {
            let (word, bit) = (tag as usize / 64, tag % 64);
            if self.used[word] & (1 << bit) == 0 {
                self.used[word] |= 1 << bit;
                self.next = if tag == self.max { 1 } else { tag + 1 };
                return Some(tag);
            }
        }
        None
    }

    /// Returns `tag` to the pool.
    ///
    /// # Panics
    /// If `tag` is not in use.
    pub fn free(&mut self, tag: u16) {
        let (word, bit) = (tag as usize / 64, tag % 64);
        assert!(
            tag != 0 && tag <= self.max && self.used[word] & (1 << bit) != 0,
            "freeing tag {tag} that is not in use"
        );
        self.used[word] &= !(1 << bit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Design D2 of `charge-slices-whole`: slices taken one after another on
    /// a CPU leave nothing between them uncounted, a long gap weighs at most
    /// `GAP_NS` on the slice after it, and none starts after it was taken.
    #[test]
    fn a_slice_starts_where_the_last_one_ended() {
        let now = 1_000_000;
        assert_eq!(slice_start(now - 700, now), now - 700);
        assert_eq!(slice_start(now - GAP_NS, now), now - GAP_NS);
        assert_eq!(slice_start(now - GAP_NS - 1, now), now - GAP_NS);
        assert_eq!(slice_start(3, now), now - GAP_NS);
        assert_eq!(slice_start(now + 5, now), now);
        assert_eq!(slice_start(3, 10), 3, "soon after boot");
    }

    impl Keyed for usize {
        fn key(&self) -> u32 {
            *self as u32
        }
    }

    impl Keyed for u32 {
        fn key(&self) -> u32 {
            *self
        }
    }

    impl Keyed for i32 {
        fn key(&self) -> u32 {
            *self as u32
        }
    }

    impl Keyed for char {
        fn key(&self) -> u32 {
            *self as u32
        }
    }

    impl<T: Keyed> Scheduler<T> {
        /// The entry known by `key`, and its wake time if it sleeps, by
        /// searching every place: what the hints must agree with.
        fn find_linear(&self, key: u32) -> Option<(&T, Option<u64>)> {
            if let Some((_, e)) = self.waiting.get(&key) {
                return Some((e, None));
            }
            let queued = self.queues.iter().flatten().map(|e| (e.1, &e.2, None));
            let asleep = self
                .sleeping
                .iter()
                .filter_map(|e| Some((e.2, e.3.as_ref()?, Some(e.0))));
            let (_, e, wake) = queued.chain(asleep).find(|e| e.0 == key)?;
            Some((e, wake))
        }
    }

    std::thread_local! {
        /// How many sleepers the lookups by key looked at.
        pub(super) static LOOKS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    }

    /// Forks of a sleeping cell, or cells asleep for good, share a wake
    /// time: finding or removing any one looks at no more of them than a
    /// binary search does (11 of 1,600, and a few as a deque lies in two
    /// parts), and they wake in the order they went to sleep.
    #[test]
    fn sleepers_with_one_wake_time_are_found_without_a_walk() {
        const N: u32 = 1600;
        let mut s = Scheduler::new(1);
        // In an order that is not their keys'.
        let keys: Vec<u32> = (0..N).map(|i| i * 7 % N).collect();
        for &key in &keys {
            s.sleep(key, 500);
        }
        let looks = |f: &mut dyn FnMut()| {
            let before = LOOKS.get();
            f();
            LOOKS.get() - before
        };
        for &key in &keys {
            let looks = looks(&mut || assert_eq!(s.find_mut(key), Some(&mut { key })));
            assert!(looks <= 16, "{looks} sleepers looked at for key {key}");
        }
        let gone = keys[N as usize / 2];
        let looks = looks(&mut || assert_eq!(s.remove(gone), Some((gone, Some(500)))));
        assert!(looks <= 16, "{looks} sleepers looked at to remove one");
        for &key in keys.iter().filter(|&&k| k != gone) {
            assert_eq!(s.next(0, 500), Some(key), "in the order they slept");
        }
        assert!(s.is_empty());
    }

    /// Work the kernel did for an entry in a queue is charged without a walk
    /// past the others, however many are ready and counted.
    #[test]
    fn a_queued_entry_is_charged_without_a_walk() {
        for n in [100, 4_000, 65_000] {
            for by_weight in [false, true] {
                let mut s = Scheduler::switchable(2);
                (0..n).for_each(|e| {
                    s.place(e);
                    assert_eq!(s.count(e, 0, true), None);
                });
                if by_weight {
                    let mut fair = Fair::new(2);
                    fair.set_domain(0, fair::DEFAULT_WEIGHT);
                    (0..n).for_each(|e| fair.set_cell(e, 0, fair::WHOLE, Vec::new()));
                    s.set_shares(Some(fair));
                }
                s.charge(0, 0, 1, 1); // the shares learn the queues
                let before = LOOKS.get();
                s.charge(0, n - 1, 7, 1);
                let looks = LOOKS.get() - before;
                assert!(
                    looks <= 64,
                    "{looks} looks, {n} ready, by weight: {by_weight}"
                );
                assert_eq!(s.count(n - 1, 2, true).map(|c| c.ns), Some(7));
            }
        }
    }

    /// Visiting each of `n` runnable entries by key, then removing each,
    /// looks at `most` of them for each at most, not at all of them; an
    /// entry that ran in between is found too.
    fn found_and_removed<F: Share>(mut s: Scheduler<u32, F>, n: u32, most: u32) {
        s.sleep(n, 500); // kept beside them
        for key in 0..n {
            s.place(key);
        }
        let keys = || (0..n).map(|i| i * 7 % n);
        let before = LOOKS.get();
        for key in keys() {
            assert_eq!(s.find_mut(key), Some(&mut { key }));
        }
        let ran = s.next(1, 0).unwrap();
        s.requeue(1, ran);
        assert_eq!(s.find(ran), Some(&ran));
        assert_eq!(s.find(n), Some(&n));
        for key in keys() {
            assert_eq!(s.remove(key), Some((key, None)));
        }
        let looks = (LOOKS.get() - before) as u32;
        assert!(looks <= most * n, "{looks} entries looked at");
        assert_eq!(s.remove(n), Some((n, Some(500))));
        assert!(s.is_empty());
    }

    #[test]
    fn runnable_entries_are_found_without_a_walk_each() {
        const N: u32 = 1600;
        // Two binary searches in 800 each, and walks past 4 times all.
        found_and_removed(Scheduler::new(2), N, 48);
        let mut by_weight = Scheduler::fair(2);
        by_weight.shares().set_domain(1, 100);
        for key in 0..=N {
            by_weight.shares().set_cell(key, 1, fair::WHOLE, Vec::new());
        }
        // And walks in the domain's heaps past 64 times all.
        found_and_removed(by_weight, N, 128);
    }

    #[test]
    fn sleepers_are_numbered_again_when_numbers_run_out() {
        let mut s = Scheduler::new(1);
        s.order = QUEUED - 3;
        for key in 0..6u32 {
            s.sleep(key, 500);
        }
        assert!(s.order < 10, "numbered again");
        for key in 0..6 {
            assert!(matches!(s.hinted(key), Some(Place::Asleep(i)) if i == key as usize));
        }
        for key in 0..6 {
            assert_eq!(s.next(0, 500), Some(key), "in the order they slept");
        }
    }

    #[test]
    fn sleepers_are_found_by_key_through_stale_and_shared_slots() {
        let mut s = Scheduler::new(2);
        // Keys 1 and 9 share a slot once there are 8 slots.
        for key in [1u32, 2, 3, 9] {
            s.sleep(key, 100 + key as u64);
        }
        assert_eq!(s.hints.slots.len(), 8);
        assert_eq!(s.find(1), Some(&1), "its slot holds 9's time");
        assert_eq!(s.find(9), Some(&9));
        // Woken: its slot still tells where it slept.
        assert_eq!(s.next(0, 102), Some(1));
        assert_eq!(s.next(0, 102), Some(2));
        s.requeue(1, 2);
        assert_eq!(s.find(2), Some(&2), "runnable now, found in a queue");
        assert_eq!(s.remove(2), Some((2, None)));
        s.sleep(2, 103); // the same time as 3
        assert_eq!(s.remove(2), Some((2, Some(103))));
        assert_eq!(s.remove(3), Some((3, Some(103))));
        assert_eq!(s.remove(2), None);
        assert_eq!(s.find(17), None, "a key no entry has");
        // Parked for good: many entries at the same time.
        for key in 20..40 {
            s.sleep(key, u64::MAX);
        }
        assert_eq!(s.remove(33), Some((33, Some(u64::MAX))));
        assert_eq!(s.len(), 1 + 19, "9 and the parked ones");
    }

    #[test]
    fn round_robin_in_arrival_order() {
        let mut s = Scheduler::new(1);
        for id in 1..=3 {
            s.place(id);
        }
        let mut order = Vec::new();
        for _ in 0..6 {
            let id = s.next(0, 0).unwrap();
            order.push(id);
            s.requeue(0, id); // preempted: back of the queue
        }
        assert_eq!(order, [1, 2, 3, 1, 2, 3]);
    }

    #[test]
    fn sleepers_wake_at_their_time_in_time_order() {
        let mut s = Scheduler::new(1);
        s.sleep('b', 200);
        s.sleep('a', 100);
        s.sleep('c', 200);
        assert_eq!(s.next_wake(), Some(100));
        assert_eq!(s.next(0, 99), None, "nobody is due yet");
        assert_eq!(s.next(0, 100), Some('a'));
        assert_eq!(s.next(0, 150), None);
        assert_eq!(s.next(0, 500), Some('b'), "equal times keep their order");
        assert_eq!(s.next(0, 500), Some('c'));
        assert_eq!(s.next_wake(), None);
    }

    #[test]
    fn woken_sleepers_queue_behind_runnable_entries() {
        let mut s = Scheduler::new(1);
        s.place(1);
        s.sleep(2, 10);
        s.place(3);
        assert_eq!(s.next(0, 10), Some(1));
        assert_eq!(s.next(0, 10), Some(3));
        assert_eq!(s.next(0, 10), Some(2));
    }

    #[test]
    fn remove_finds_runnable_and_sleeping_entries_by_key() {
        let mut s = Scheduler::new(1);
        s.place(1);
        s.sleep(2, 10);
        assert_eq!(s.len(), 2);
        assert_eq!(s.find(2), Some(&2));
        // The key is the one the entry had when it was added.
        *s.find_mut(1).unwrap() = 3;
        assert_eq!(s.find(1), Some(&3));
        assert_eq!(s.find(3), None);
        *s.find_mut(1).unwrap() = 1;
        assert_eq!(s.remove(2), Some((2, Some(10))));
        assert_eq!(s.remove(9), None);
        assert_eq!(s.remove(1), Some((1, None)));
        assert!(s.is_empty());
    }

    #[test]
    fn pop_empties_every_place() {
        let mut s = Scheduler::new(2);
        s.place(1);
        s.place(2);
        s.sleep(3, 10);
        s.wait(4, 4, Some(5));
        let mut seen: Vec<i32> = core::iter::from_fn(|| s.pop()).collect();
        seen.sort_unstable();
        assert_eq!(seen, [1, 2, 3, 4]);
        assert!(s.is_empty());
        assert_eq!(s.next_wake(), None);
    }

    #[test]
    fn new_entries_spread_and_cpus_keep_their_own() {
        let mut s = Scheduler::new(3);
        assert_eq!(
            [s.place('a'), s.place('b'), s.place('c'), s.place('d')],
            [0, 1, 2, 0]
        );
        assert_eq!(s.next(1, 0), Some('b'));
        assert_eq!(s.requeue(1, 'b'), 1, "back to its CPU");
        assert_eq!(s.next(0, 0), Some('a'));
        assert_eq!(s.next(0, 0), Some('d'));
        assert_eq!(
            s.next(0, 0),
            Some('c'),
            "empty: steals the oldest of the others"
        );
        assert_eq!(s.next(0, 0), Some('b'));
        assert_eq!(s.next(0, 0), None);
    }

    #[test]
    fn requeue_keeps_queues_within_one_entry() {
        let mut s = Scheduler::new(2);
        for e in 0..4 {
            s.requeue(0, e); // all ran on CPU 0
        }
        // CPU 0 keeps an entry while it holds no more than CPU 1, else the
        // entry goes to CPU 1.
        assert_eq!(s.next(1, 0), Some(1), "CPU 1 got the second one");
        assert_eq!(s.next(1, 0), Some(3));
        assert_eq!(s.next(1, 0), Some(0), "then steals");
    }

    #[test]
    fn next_oldest_is_round_robin_over_every_queue() {
        let mut s = Scheduler::new(4);
        for id in 1..=5 {
            s.place(id);
        }
        let mut order = Vec::new();
        for _ in 0..10 {
            let id = s.next_oldest(0).unwrap();
            order.push(id);
            s.requeue(0, id);
        }
        assert_eq!(order, [1, 2, 3, 4, 5, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn woken_sleepers_join_the_cpu_that_finds_them() {
        let mut s = Scheduler::new(2);
        s.sleep('z', 10);
        s.place('a');
        assert_eq!(s.next(1, 10), Some('z'), "woken onto CPU 1's queue");
        assert_eq!(s.next(1, 10), Some('a'));
    }

    /// One step of a simulated CPU in the interleaving tests.
    #[derive(Debug, Clone, Copy)]
    enum Op {
        /// The CPU takes its next entry, if it has none running.
        Take(usize),
        /// The CPU's running entry is preempted (back in a queue).
        Preempt(usize),
        /// The CPU's running entry sleeps for this long.
        Sleep(usize, u64),
        /// Time passes.
        Tick(u64),
        /// The host takes this entry out by its key, if no CPU runs it, and
        /// puts it back where it was (asleep, or runnable).
        Host(usize),
    }

    fn op(cpus: usize) -> impl Strategy<Value = Op> {
        prop_oneof![
            (0..cpus).prop_map(Op::Take),
            (0..cpus).prop_map(Op::Preempt),
            (0..cpus, 1u64..20).prop_map(|(c, d)| Op::Sleep(c, d)),
            (1u64..10).prop_map(Op::Tick),
            (0usize..12).prop_map(Op::Host),
        ]
    }

    proptest! {
        /// Several CPUs taking, preempting and putting to sleep entries, and
        /// the host taking entries out by key and putting them back, in
        /// any interleaving: no entry is lost or held twice, none runs
        /// before its wake time, and a CPU finds nothing only when no queue
        /// holds anything and no sleeper is due.
        #[test]
        fn interleaved_cpus_lose_nothing_and_never_idle_with_work(
            cpus in 1usize..5,
            entries in 1usize..12,
            ops in proptest::collection::vec(op(4), 1..300),
        ) {
            let mut s = Scheduler::new(cpus);
            for e in 0..entries {
                s.place(e);
            }
            let mut running: Vec<Option<usize>> = vec![None; cpus];
            let mut wake = vec![0u64; entries];
            let mut now = 0;
            for op in ops {
                match op {
                    Op::Take(c) if c < cpus && running[c].is_none() => {
                        let due = s.next_wake().is_some_and(|t| t <= now);
                        prop_assert_eq!(s.has_runnable(), s.runnable() > 0);
                        let work = s.runnable() > 0 || due;
                        running[c] = s.next(c, now);
                        prop_assert_eq!(running[c].is_some(), work);
                        if let Some(e) = running[c] {
                            prop_assert!(wake[e] <= now, "{} woke early", e);
                        }
                    }
                    Op::Preempt(c) if c < cpus => {
                        if let Some(e) = running[c].take() {
                            s.requeue(c, e);
                        }
                    }
                    Op::Sleep(c, d) if c < cpus => {
                        if let Some(e) = running[c].take() {
                            wake[e] = now + d;
                            s.sleep(e, now + d);
                        }
                    }
                    Op::Tick(d) => now += d,
                    Op::Host(e) if e < entries => {
                        let taken = s.remove(e as u32);
                        if running.contains(&Some(e)) {
                            prop_assert!(taken.is_none(), "{} is running", e);
                        } else {
                            let (got, wake_at) = taken.expect("not running: in the scheduler");
                            prop_assert_eq!(got, e);
                            match wake_at {
                                Some(t) => s.sleep(e, t),
                                None => {
                                    s.place(e);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                // Every entry is in exactly one place.
                let mut seen = vec![0; entries];
                for e in running.iter().flatten() {
                    seen[*e] += 1;
                }
                for (e, n) in seen.iter_mut().enumerate() {
                    if s.find(e as u32).is_some() {
                        *n += 1;
                    }
                }
                prop_assert!(seen.iter().all(|&n| n == 1), "{:?}", seen);
                prop_assert_eq!(s.len() + running.iter().flatten().count(), entries);
            }
        }

        /// Rounds in which every CPU, in any order, takes an entry and puts
        /// it back: every entry runs at least once in any `entries`
        /// consecutive rounds (nobody starves), and the queues never differ
        /// by more than a couple of entries.
        #[test]
        fn rounds_of_cpus_starve_nobody(
            cpus in 1usize..5,
            entries in 1usize..12,
            orders in proptest::collection::vec(
                Just((0..4).collect::<Vec<usize>>()).prop_shuffle(), 30),
        ) {
            let mut s = Scheduler::new(cpus);
            for e in 0..entries {
                s.place(e);
            }
            let mut last_run = vec![0usize; entries];
            for (round, order) in orders.iter().enumerate() {
                let mut taken = Vec::new();
                for &c in order.iter().filter(|&&c| c < cpus) {
                    if let Some(e) = s.next(c, 0) {
                        last_run[e] = round;
                        taken.push((c, e));
                    }
                }
                for (c, e) in taken {
                    s.requeue(c, e);
                }
                for (e, &last) in last_run.iter().enumerate() {
                    prop_assert!(round - last < entries.max(1),
                        "entry {} waited since round {}", e, last);
                }
                let lens: Vec<usize> = (0..cpus).map(|c| s.queues[c].len()).collect();
                let (min, max) = (lens.iter().min().unwrap(), lens.iter().max().unwrap());
                prop_assert!(max - min <= 2, "unbalanced queues {:?}", lens);
            }
        }

        /// With one CPU, `next` and `next_oldest` are the same round robin.
        #[test]
        fn one_cpu_next_is_next_oldest(
            ops in proptest::collection::vec((any::<bool>(), 0u64..50), 1..40)
        ) {
            let (mut a, mut b) = (Scheduler::new(1), Scheduler::new(1));
            for (id, &(sleeps, t)) in ops.iter().enumerate() {
                if sleeps { a.sleep(id, t); b.sleep(id, t); } else { a.place(id); b.place(id); }
            }
            for now in 0..=50 {
                loop {
                    let (x, y) = (a.next(0, now), b.next_oldest(now));
                    prop_assert_eq!(x, y);
                    match x {
                        Some(id) if id % 3 == 0 => { a.requeue(0, id + 100); b.requeue(0, id + 100); }
                        Some(_) => {}
                        None => break,
                    }
                }
            }
        }
    }

    /// A step of a simulated CPU, or of the host, with exclusive sets.
    #[derive(Debug, Clone, Copy)]
    enum SetOp {
        Take(usize),
        Preempt(usize),
        Sleep(usize, u64),
        /// The CPU's running entry waits until it is woken.
        Wait(usize),
        /// The CPU wakes this entry if it waits.
        Wake(usize, usize),
        Tick(u64),
        Host(usize),
        /// The host gives the CPUs new classes: per CPU, 0 shared, else
        /// the set of domain 1 or 2 (CPUs 0 and 1 stay shared: the boot CPU
        /// and the one beside it a set leaves).
        Classes([u8; 4]),
    }

    fn set_op() -> impl Strategy<Value = SetOp> {
        prop_oneof![
            4 => (0..4usize).prop_map(SetOp::Take),
            3 => (0..4usize).prop_map(SetOp::Preempt),
            1 => (0..4usize, 1u64..20).prop_map(|(c, d)| SetOp::Sleep(c, d)),
            1 => (0..4usize).prop_map(SetOp::Wait),
            1 => (0..4usize, 0..10usize).prop_map(|(c, e)| SetOp::Wake(c, e)),
            1 => (1u64..10).prop_map(SetOp::Tick),
            1 => (0..10usize).prop_map(SetOp::Host),
            1 => proptest::array::uniform4(0u8..3).prop_map(SetOp::Classes),
        ]
    }

    /// The model: the CPUs of domain `d`'s set when CPU `c` is in class
    /// `classes[c]`, and each entry's allowed CPUs (the shared ones without
    /// a set), computed apart from [`Sets`]; and the sets the host gives.
    fn sets_of(cpus: usize, classes: [u8; 4], domains: &[u8]) -> (Option<Sets>, Vec<u64>) {
        // A domain with no entry here holds no CPU: the host gives sets
        // with cells.
        let set = |d: u8| {
            let mine = (2..cpus).filter(|&c| classes[c] == d && domains.contains(&d));
            mine.fold(0u64, |m, c| m | 1 << c)
        };
        let shared = ((1u64 << cpus) - 1) & !set(1) & !set(2);
        let with = |d: u8| d != 0 && set(d) != 0;
        let allowed = domains
            .iter()
            .map(|&d| if with(d) { set(d) } else { shared })
            .collect();
        let keys = domains.iter().enumerate().filter(|&(_, &d)| with(d));
        let keys = keys.map(|(e, &d)| (e as u32, set(d))).collect();
        (Sets::new(cpus, keys), allowed)
    }

    /// CPUs and the host in any interleaving, with sets given and changed
    /// at any time (see [`exclusive_sets_hold`]).
    fn exclusive_sets_hold_in<F: Share>(
        mut s: Scheduler<usize, F>,
        cpus: usize,
        domains: &[u8],
        classes: [u8; 4],
        ops: &[SetOp],
    ) -> Result<(), TestCaseError> {
        let entries = domains.len();
        let (sets, mut allowed) = sets_of(cpus, classes, domains);
        s.set_sets(sets);
        for e in 0..entries {
            s.place(e);
        }
        let mut running: Vec<Option<usize>> = vec![None; cpus];
        let mut waiting = vec![false; entries];
        let mut now = 0;
        for &op in ops {
            match op {
                SetOp::Take(c) if c < cpus && running[c].is_none() => {
                    running[c] = s.next(c, now);
                    if let Some(e) = running[c] {
                        prop_assert!(
                            allowed[e] & 1 << c != 0,
                            "entry {} (domain {}) ran on CPU {}, allowed {:#b}",
                            e,
                            domains[e],
                            c,
                            allowed[e]
                        );
                    } else {
                        let queued = s.queues.iter().flatten();
                        prop_assert!(
                            queued.clone().all(|q| allowed[q.2] & 1 << c == 0),
                            "CPU {} idles with work it may run",
                            c
                        );
                    }
                }
                SetOp::Preempt(c) if c < cpus => {
                    if let Some(e) = running[c].take() {
                        s.requeue_charged(c, e, || (5, now));
                    }
                }
                SetOp::Sleep(c, d) if c < cpus => {
                    if let Some(e) = running[c].take() {
                        s.sleep(e, now + d);
                    }
                }
                SetOp::Wait(c) if c < cpus => {
                    if let Some(e) = running[c].take() {
                        s.wait(e as u32, e, None);
                        waiting[e] = true;
                    }
                }
                SetOp::Wake(c, e) if c < cpus && e < entries && waiting[e] => {
                    let woke = s.wake(c, e as u32, |_| {});
                    prop_assert!(woke, "{} waited", e);
                    waiting[e] = false;
                }
                SetOp::Tick(d) => now += d,
                SetOp::Host(e) if e < entries && !running.contains(&Some(e)) => {
                    let (got, wake) = s.remove(e as u32).expect("not running");
                    prop_assert_eq!(got, e);
                    waiting[e] = false;
                    match wake {
                        Some(t) => s.sleep(e, t),
                        None => {
                            s.place(e);
                        }
                    }
                }
                SetOp::Classes(classes) => {
                    let sets;
                    (sets, allowed) = sets_of(cpus, classes, domains);
                    s.set_sets(sets);
                }
                _ => {}
            }
            // Queued only where it may run, and lost nowhere.
            for (q, queue) in s.queues.iter().enumerate() {
                for &(_, _, e) in queue {
                    prop_assert!(allowed[e] & 1 << q != 0, "{} queued on CPU {}", e, q);
                }
            }
            prop_assert_eq!(s.len() + running.iter().flatten().count(), entries);
            // An idle CPU that may run a queued entry is one a wake-up
            // reaches: a CPU of its class.
            let idle = (0..cpus)
                .filter(|&c| running[c].is_none())
                .fold(0u64, |m, c| m | 1 << c);
            let wake = s.wanting(idle, None);
            prop_assert_eq!(wake & !idle, 0);
            for c in (0..cpus).filter(|&c| idle & 1 << c != 0) {
                let work = s
                    .queues
                    .iter()
                    .flatten()
                    .any(|q| allowed[q.2] & 1 << c != 0);
                prop_assert_eq!(work, wake & s.peers(c) != 0, "CPU {} with work {}", c, work);
            }
        }
        Ok(())
    }

    proptest! {
        /// Exclusive CPU sets (design D17 of `add-cell-hierarchy`): CPUs
        /// taking, preempting, putting to sleep and waking entries, and the
        /// host taking them out, putting them back and changing the sets,
        /// in any interleaving, round robin or by weight: no entry ever
        /// runs or is queued outside its domain's set, no entry of another
        /// domain ever runs on a set's CPU, and a CPU (outside a set too)
        /// idles only when nothing it may run is queued.
        #[test]
        fn exclusive_sets_hold(
            cpus in 2usize..5,
            domains in proptest::collection::vec(0u8..3, 1..10),
            classes in proptest::array::uniform4(0u8..3),
            ops in proptest::collection::vec(set_op(), 1..300),
        ) {
            exclusive_sets_hold_in(Scheduler::new(cpus), cpus, &domains, classes, &ops)?;
            let mut s = Scheduler::fair(cpus);
            for d in 0..3u8 {
                s.shares().set_domain(d.into(), 100 * (u32::from(d) + 1));
            }
            for (e, &d) in domains.iter().enumerate() {
                let share = fair::WHOLE / domains.iter().filter(|&&x| x == d).count() as u64;
                s.shares().set_cell(e as u32, d.into(), share, Vec::new());
            }
            exclusive_sets_hold_in(s, cpus, &domains, classes, &ops)?;
        }

        /// A busy machine: every CPU takes and preempts in turn. Each CPU
        /// of a domain's set runs that domain's entries while it has more
        /// than its CPUs, and the shared CPUs serve every other entry:
        /// none of them waits behind a set's idle CPU.
        #[test]
        fn exclusive_sets_leave_no_cpu_idle_with_work_it_may_run(
            orders in proptest::collection::vec(
                Just((0..4).collect::<Vec<usize>>()).prop_shuffle(), 1..40),
        ) {
            // CPUs 2 and 3 for domain 1's three entries; six others.
            let domains = [1, 1, 1, 0, 0, 0, 0, 0, 0];
            let (sets, allowed) = sets_of(4, [0, 0, 1, 1], &domains);
            let mut s = Scheduler::new(4);
            s.set_sets(sets);
            for e in 0..domains.len() {
                s.place(e);
            }
            for order in orders {
                let mut ran = Vec::new();
                for c in order {
                    let e = s.next(c, 0).expect("every CPU has work it may run");
                    prop_assert!(allowed[e] & 1 << c != 0);
                    ran.push((c, e));
                }
                for (c, e) in ran {
                    s.requeue(c, e);
                }
            }
        }
    }

    #[test]
    fn exclusive_sets_move_queued_entries_when_they_change() {
        let mut s = Scheduler::new(4);
        for e in 0..8usize {
            s.place(e);
        }
        // Entries 0 to 3 get CPUs 2 and 3; the others leave them.
        let keys = (0..4).map(|k| (k, 0b1100)).collect();
        s.set_sets(Sets::new(4, keys));
        for (cpu, queue) in s.queues.iter().enumerate() {
            let mine = |e: usize| (e < 4) == (cpu >= 2);
            assert!(queue.iter().all(|q| mine(q.2)), "CPU {cpu}: {queue:?}");
        }
        assert_eq!(s.runnable(), 8);
        // Stepping alone, CPU 0 runs only the shared entries.
        let mut seen: Vec<usize> = core::iter::from_fn(|| s.next_oldest(0)).collect();
        seen.sort_unstable();
        assert_eq!(seen, [4, 5, 6, 7]);
        s.set_sets(None);
        assert_eq!(s.next(0, 0).map(|e| e < 4), Some(true), "steals again");
    }

    #[test]
    fn waiters_wake_together_or_at_their_deadline() {
        let mut s = Scheduler::new(1);
        s.wait(1, 'a', None);
        s.wait(2, 'b', Some(100));
        s.sleep('c', 50);
        assert_eq!(s.len(), 3);
        assert_eq!(s.waiting(), 2);
        assert_eq!(s.next_wake(), Some(50), "the earlier of sleeper and waiter");
        assert_eq!(s.next(0, 60), Some('c'));
        assert_eq!(s.next_wake(), Some(100));
        assert_eq!(s.next(0, 99), None, "a deadline is never early");
        assert_eq!(s.next(0, 100), Some('b'));
        assert_eq!(s.next(0, 1_000), None, "no deadline: waits for a wake");
        assert_eq!(s.next_wake(), None);
        assert_eq!(s.find(1), Some(&'a'), "by the key it waits with");
        assert!(!s.wake(0, 2, |_| {}), "no longer waits");
        assert!(s.wake(0, 1, |_| {}));
        assert_eq!(s.waiting(), 0);
        assert_eq!(s.next(0, 0), Some('a'));
    }

    #[test]
    fn the_least_urgent_come_first() {
        let mut s = Scheduler::new(1);
        s.place(1);
        s.sleep(2, 50);
        s.wait(3, 3, None);
        s.wait(4, 4, Some(70));
        s.sleep(5, u64::MAX);
        s.wait(6, 6, Some(40));
        s.wait(7, 7, None);
        s.sleep(8, 60);
        let mut seen = Vec::new();
        s.least_urgent(|e| {
            seen.push(*e);
            true
        });
        assert_eq!(seen, [7, 3, 5, 4, 8, 2, 6], "the runnable one not shown");
        let mut first = Vec::new();
        s.least_urgent(|e| {
            first.push(*e);
            first.len() < 3
        });
        assert_eq!(first, [7, 3, 5], "until told to stop");
    }

    #[test]
    fn a_removed_waiter_comes_back_runnable() {
        let mut s = Scheduler::new(1);
        s.wait(7, 1, Some(10));
        *s.find_mut(7).unwrap() = 2;
        assert_eq!(s.remove(7), Some((2, None)));
        assert!(s.is_empty());
        assert_eq!(s.next_wake(), None, "its deadline went with it");
    }

    #[test]
    fn due_entries_are_shown_as_they_become_runnable() {
        let mut s = Scheduler::new(2);
        s.sleep(1, 50);
        s.sleep(2, 70);
        s.wait(3, 3, Some(60));
        s.wait(4, 4, None);
        let mut seen = Vec::new();
        s.wake_due(1, 65, |&mut e| seen.push(e));
        assert_eq!(seen, [1, 3], "the sleeper, then the waiter, both due");
        assert_eq!((s.runnable(), s.waiting()), (2, 1));
        assert_eq!(s.next(1, 65), Some(1), "on the waking CPU's queue");
        assert_eq!(s.next(1, 65), Some(3));
        assert_eq!(s.next(1, 65), None);
    }

    #[test]
    fn woken_waiters_join_the_waking_cpu() {
        let mut s = Scheduler::new(2);
        s.wait(1, 'w', None);
        s.wake(1, 1, |_| {});
        assert_eq!(s.next(1, 0), Some('w'));
    }

    #[test]
    fn only_the_named_waiters_wake() {
        let mut s = Scheduler::new(1);
        for key in 1..=4 {
            s.wait(key, key, None);
        }
        let mut seen = Vec::new();
        for key in [3, 1, 9] {
            s.wake(0, key, |&mut e| seen.push(e));
        }
        assert_eq!(seen, [3, 1], "a key that does not wait wakes nobody");
        assert_eq!(s.waiting(), 2);
        assert_eq!(s.next(0, 0), Some(3), "in the order they were woken");
        assert_eq!(s.next(0, 0), Some(1));
        assert_eq!(s.next(0, 0), None);
    }

    #[test]
    fn tags_are_unique_until_freed_and_reused_late() {
        let mut pool = TagPool::new(3);
        assert_eq!(
            [pool.alloc(), pool.alloc(), pool.alloc()],
            [Some(1), Some(2), Some(3)]
        );
        assert_eq!(pool.alloc(), None, "all in use");
        pool.free(2);
        assert_eq!(pool.alloc(), Some(2));
        pool.free(1);
        pool.free(3);
        assert_eq!(
            pool.alloc(),
            Some(3),
            "next fit: the search goes on after the last tag handed out"
        );
        let mut none = TagPool::NONE;
        assert_eq!(none.alloc(), None, "no tags at all");
    }

    #[test]
    #[should_panic(expected = "not in use")]
    fn freeing_a_free_tag_panics() {
        TagPool::new(4).free(2);
    }

    /// What happens to the scheduler in [`hints_agree_with_a_search`].
    #[derive(Debug, Clone)]
    enum Move {
        Place(u32),
        Sleep(u32, u64),
        Wait(u32, Option<u64>),
        Next(usize, u64),
        Wake(usize, u32),
        Remove(u32),
        Change(u32),
    }

    fn a_move() -> impl Strategy<Value = Move> {
        // Few keys, spread so that several share each slot.
        let key = (0u32..12, 0u32..3).prop_map(|(k, m)| k + 64 * m);
        prop_oneof![
            key.clone().prop_map(Move::Place),
            (key.clone(), 0u64..40).prop_map(|(k, t)| Move::Sleep(k, t)),
            (key.clone(), proptest::option::of(0u64..40)).prop_map(|(k, d)| Move::Wait(k, d)),
            (0usize..2, 0u64..40).prop_map(|(c, t)| Move::Next(c, t)),
            (0usize..2, key.clone()).prop_map(|(c, k)| Move::Wake(c, k)),
            key.clone().prop_map(Move::Remove),
            key.prop_map(Move::Change),
        ]
    }

    /// Holes left by sleepers that leave the middle never make the
    /// sleepers need more than the room taken for as many live ones
    /// (change `refuse-shares-without-memory`).
    #[test]
    fn holes_need_no_more_room_than_live_sleepers() {
        let mut s = Scheduler::new(1);
        let mut room = fair::Room {
            take: true,
            ..fair::Room::default()
        };
        // More room in the queue than asleep: the sleepers' is the least.
        assert!(s.room(&mut room, 0, 1000));
        for table in 1.. {
            if !s.room(&mut room, table, 100) {
                break;
            }
        }
        let n = s.room_for() as u32;
        assert!(!room.short && n >= 100);
        // As many asleep as there is room for; then, again and again, one
        // leaves the middle and another comes.
        for k in 0..n {
            s.sleep(k, u64::from(k));
        }
        for k in n..4 * n {
            let gone = (k - n) * 7 % k + 1;
            if s.remove(gone).is_some() {
                s.sleep(k, u64::from(gone));
            }
            assert_eq!(s.room_for(), n as usize, "after {k}");
        }
    }

    proptest! {
        /// Whatever entries come and go, finding, changing and removing by
        /// key give what a search of every place gives.
        #[test]
        fn hints_agree_with_a_search(
            moves in proptest::collection::vec(a_move(), 1..200),
            left in 0u32..100,
        ) {
            // Entries are (key, version): the key is what the scheduler
            // keeps, the version what a change made.
            #[derive(Debug, Clone, Copy, PartialEq)]
            struct E(u32, u32);
            impl Keyed for E {
                fn key(&self) -> u32 {
                    self.0
                }
            }
            let mut s = Scheduler::new(2);
            s.order = QUEUED - 1 - left; // the numbers run out on the way
            let mut held = std::collections::BTreeSet::new();
            let mut now = 0;
            for m in moves {
                match m {
                    Move::Place(k) if held.insert(k) => { s.place(E(k, 0)); }
                    Move::Sleep(k, t) if held.insert(k) => s.sleep(E(k, 0), now + t),
                    Move::Wait(k, d) if held.insert(k) => s.wait(k, E(k, 0), d.map(|d| now + d)),
                    Move::Next(cpu, t) => {
                        now += t;
                        // Run and give back at once, or leave it out.
                        if let Some(e) = s.next(cpu, now) {
                            if e.0 % 2 == 0 { s.requeue(cpu, e); } else { held.remove(&e.0); }
                        }
                    }
                    Move::Wake(cpu, k) => { s.wake(cpu, k, |_| {}); }
                    Move::Remove(k) => {
                        let want = s.find_linear(k).map(|(&e, w)| (e, w));
                        prop_assert_eq!(s.remove(k), want);
                        held.remove(&k);
                    }
                    Move::Change(k) => {
                        if let Some(e) = s.find_mut(k) {
                            e.1 += 1;
                        }
                    }
                    _ => {}
                }
                for k in (0..12).flat_map(|k| [k, k + 64, k + 128]) {
                    let want = s.find_linear(k).map(|(&e, _)| e);
                    prop_assert_eq!(s.find(k).copied(), want, "key {}", k);
                    prop_assert_eq!(want.is_some(), held.contains(&k), "key {}", k);
                }
            }
        }

        /// Sleepers removed in any order, from the middle too, leave the
        /// others in their order: they wake by time, equal times in the
        /// order they went to sleep, and the count and the next wake agree
        /// throughout (design D3 of `tree-in-parts`). Some are put back at
        /// once at their time, as a cell taken out and put back is: each
        /// then wakes behind the others of its time, as a sleeper that
        /// came last. Checked against a plain sorted list.
        #[test]
        fn removed_sleepers_leave_the_others_in_order(
            wakes in proptest::collection::vec(0u64..8, 1..300),
            gone in proptest::collection::vec((any::<prop::sample::Index>(), any::<bool>()), 0..300),
            later in proptest::collection::vec(0u64..8, 0..20),
        ) {
            let mut s = Scheduler::new(1);
            for (id, &t) in wakes.iter().enumerate() {
                s.sleep(id as u32, t);
            }
            // (wake time, when it went to sleep, id), in waking order.
            let mut model: Vec<(u64, usize, usize)> =
                wakes.iter().enumerate().map(|(id, &t)| (t, id, id)).collect();
            model.sort();
            let mut slept = wakes.len();
            for (g, back) in gone {
                if model.is_empty() {
                    break;
                }
                let (t, _, id) = model.remove(g.index(model.len()));
                prop_assert_eq!(s.remove(id as u32), Some((id as u32, Some(t))));
                if back {
                    s.sleep(id as u32, t);
                    let at = model.partition_point(|e| e.0 <= t);
                    model.insert(at, (t, slept, id));
                    slept += 1;
                    prop_assert_eq!(s.find(id as u32), Some(&(id as u32)));
                }
                prop_assert_eq!(s.len(), model.len());
                prop_assert_eq!(s.next_wake(), model.iter().map(|e| e.0).min());
            }
            // More go to sleep among the holes.
            for (i, &t) in later.iter().enumerate() {
                let id = wakes.len() + i;
                s.sleep(id as u32, t);
                model.push((t, slept, id));
                slept += 1;
            }
            model.sort();
            let mut woke = Vec::new();
            for now in 0..8 {
                while let Some(id) = s.next(0, now) {
                    woke.push((now, id as usize));
                }
            }
            let want: Vec<usize> = model.iter().map(|e| e.2).collect();
            prop_assert_eq!(woke.iter().map(|e| e.1).collect::<Vec<_>>(), want);
            prop_assert!(woke.iter().all(|&(now, id)| model.iter().any(|e| e.2 == id && e.0 == now)));
            prop_assert!(s.is_empty());
        }

        /// Whatever the mix of adds, sleeps and steps, every entry comes out
        /// exactly once, never before its wake time.
        #[test]
        fn every_entry_runs_once_and_never_early(
            ops in proptest::collection::vec((any::<bool>(), 0u64..50), 1..60)
        ) {
            let mut s = Scheduler::new(1);
            let mut wake = Vec::new();
            for (id, &(sleeps, t)) in ops.iter().enumerate() {
                if sleeps { s.sleep(id, t); } else { s.place(id); }
                wake.push(if sleeps { t } else { 0 });
            }
            let mut seen = vec![false; ops.len()];
            for now in 0..=50 {
                while let Some(id) = s.next(0, now) {
                    prop_assert!(!seen[id], "entry {} ran twice", id);
                    prop_assert!(wake[id] <= now, "entry {} woke early", id);
                    seen[id] = true;
                }
            }
            prop_assert!(seen.iter().all(|&s| s));
        }

        /// Waiters with deadlines never come out early, and every waiter
        /// comes out exactly once, whether by deadline or by a wake.
        #[test]
        fn waiters_are_never_early_or_lost(
            ops in proptest::collection::vec((proptest::option::of(0u64..50), any::<bool>()), 1..60)
        ) {
            let mut s = Scheduler::new(1);
            for (id, &(deadline, _)) in ops.iter().enumerate() {
                s.wait(id as u32, id, deadline);
            }
            let mut seen = vec![false; ops.len()];
            for now in 0..=50u64 {
                let woken = now as usize % ops.len();
                if ops[woken].1 && now % 7 == 0 {
                    s.wake(0, woken as u32, |_| {});
                    while let Some(id) = s.next(0, now) {
                        prop_assert!(!seen[id]);
                        prop_assert!(id == woken || ops[id].0.is_some_and(|d| d <= now));
                        seen[id] = true;
                    }
                }
                while let Some(id) = s.next(0, now) {
                    prop_assert!(!seen[id], "entry {} ran twice", id);
                    prop_assert!(ops[id].0.is_some_and(|d| d <= now), "entry {} woke early", id);
                    seen[id] = true;
                }
            }
            for id in 0..ops.len() {
                s.wake(0, id as u32, |_| {});
            }
            while let Some(id) = s.next(0, 50) {
                prop_assert!(!seen[id]);
                prop_assert!(ops[id].0.is_none());
                seen[id] = true;
            }
            prop_assert!(seen.iter().all(|&s| s));
        }
    }

    #[test]
    fn take_removes_only_a_runnable_entry() {
        let mut s = Scheduler::new(2);
        s.place(1u32);
        s.place(2);
        s.place(3);
        s.sleep(4, 100);
        s.wait(5, 5, Some(100));
        assert_eq!(s.take(4), None, "asleep");
        assert_eq!(s.take(5), None, "waiting");
        assert_eq!(s.take(9), None, "unknown");
        assert_eq!(s.take(3), Some(3), "from either queue");
        assert_eq!(s.take(3), None, "taken once");
        assert_eq!(s.runnable(), 2);
        s.wake_due(1, 100, |_| {});
        assert_eq!(s.take(4), Some(4), "its time came");
        // The others keep their order.
        assert_eq!(s.next_oldest(100), Some(1));
        assert_eq!(s.next_oldest(100), Some(2));
        assert_eq!(s.next_oldest(100), Some(5));
    }

    /// The held cell of the model below ([`steps_to_pause`]).
    const HELD: u32 = 1_000;

    /// A host stepping one CPU (change `fix-node-pause`): `busy` cells
    /// each use a whole slice; the held cell has printed its line at time
    /// 0, and its main thread sleeps `pause_ns` from then. Another of its
    /// threads can still run: it runs `runs` times for `run_ns` each, the
    /// cell's slice ending after each (a yield, or a block while the host
    /// holds it); after the last run every thread waits. Each step takes
    /// the held cell first if `first`, else the one that has waited
    /// longest. Returns whether the host saw every thread of the held cell
    /// wait before its main thread went past the pause.
    fn steps_to_pause(busy: u32, runs: u32, run_ns: u64, pause_ns: u64, first: bool) -> bool {
        let mut s = Scheduler::new(1);
        for key in 0..busy {
            s.place(key);
        }
        s.place(HELD);
        let (mut now, mut left) = (0, runs);
        loop {
            let next = if first { s.take(HELD) } else { None };
            let key = next.or_else(|| s.next_oldest(now)).expect("a cell runs");
            if key != HELD {
                now += SLICE_NS;
                s.requeue(0, key);
                continue;
            }
            if now >= pause_ns {
                return false; // its main thread runs on, past the pause
            }
            now += run_ns;
            left -= 1;
            if left == 0 {
                return true; // every thread waits: the host sees the pause
            }
            s.requeue(0, HELD);
        }
    }

    #[test]
    fn a_pause_behind_busy_cells_passes_unseen_in_turn() {
        // The race of `ktest-node`: Node.js's thread woken at `warm` waits
        // behind three busy cells, longer than the 50 ms timer.
        assert!(!steps_to_pause(3, 2, 100_000, 50_000_000, false));
        assert!(steps_to_pause(3, 2, 100_000, 50_000_000, true));
    }

    proptest! {
        /// Taken first, a held cell pauses whatever the other cells do,
        /// as long as its own threads settle within its pause.
        #[test]
        fn a_held_cell_taken_first_is_seen_at_its_pause(
            busy in 0u32..16,
            runs in 1u32..32,
            run_ns in 1u64..2_000_000,
            spare_ns in 1u64..50_000_000,
        ) {
            let pause_ns = u64::from(runs) * run_ns + spare_ns;
            prop_assert!(steps_to_pause(busy, runs, run_ns, pause_ns, true));
        }
    }
}
