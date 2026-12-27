//! The CPU time of the cells somebody asked about (change `show-cell-usage`,
//! design D2): what their slices took, whatever way cells share the CPUs.

use alloc::collections::BTreeMap;
use core::cmp::Ordering;

/// How long the count goes on after the last question.
pub const KEEP_NS: u64 = 600_000_000_000;

/// The CPU time counted of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Count {
    pub ns: u64,
    /// When it was first asked about.
    pub since: u64,
}

/// An entry's key, whose comparisons tests count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Key(u32);

impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        super::looked();
        self.0.cmp(&other.0)
    }
}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The counts, from a first question until [`KEEP_NS`] after the last.
/// Stopped, they are freed apart, an entry at a time ([`Iterator`]): as many
/// as there are cells would take long to free at once.
#[derive(Debug, Clone)]
pub struct Counts {
    counts: BTreeMap<Key, Count>,
    asked: u64,
    /// When the first question came: what tells these counts from others.
    pub(super) start: u64,
}

impl Counts {
    pub(super) fn new(now: u64) -> Self {
        Self {
            counts: BTreeMap::new(),
            asked: now,
            start: now,
        }
    }

    /// Whether the last question is too long ago at `now`.
    pub(super) fn is_over(&self, now: u64) -> bool {
        now.saturating_sub(self.asked) >= KEEP_NS
    }

    /// A question at `now`, about no entry yet.
    pub(super) fn asked(&mut self, now: u64) {
        self.asked = self.asked.max(now);
    }

    /// What was counted of the entry known by `key`, or `None` if its count
    /// starts now, where there is `room` for one more.
    pub(super) fn ask(&mut self, key: u32, now: u64, room: bool) -> Option<Count> {
        self.asked(now);
        let count = self.counts.get(&Key(key)).copied();
        if count.is_none() && room {
            self.add_entry(key, now);
        }
        count
    }

    pub(super) fn add_entry(&mut self, key: u32, now: u64) {
        self.counts.insert(Key(key), Count { ns: 0, since: now });
    }

    pub(super) fn add(&mut self, key: u32, ns: u64) {
        if let Some(c) = self.counts.get_mut(&Key(key)) {
            c.ns += ns;
        }
    }

    pub(super) fn remove(&mut self, key: u32) -> Option<Count> {
        self.counts.remove(&Key(key))
    }
}

impl Iterator for Counts {
    type Item = Count;

    fn next(&mut self) -> Option<Count> {
        self.counts.pop_first().map(|(_, c)| c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fair::Fair;
    use crate::{Scheduler, tests::LOOKS};
    use alloc::vec::Vec;
    use proptest::prelude::*;

    const S: u64 = 1_000_000_000;

    fn by_weight(cpus: usize, entries: u32) -> Scheduler<u32, Option<Fair>> {
        let mut s = Scheduler::switchable(cpus);
        s.set_shares(Some(<Fair as crate::Share>::new(cpus)));
        let f = s.shares().as_mut().unwrap();
        // Some under a cap that their slices use up.
        f.set_cap(7, Some(S / 1000), 0);
        for key in 0..entries {
            f.set_domain(key % 3, 100 * (key % 3 + 1));
            let caps = if key % 4 == 0 {
                alloc::vec![7]
            } else {
                Vec::new()
            };
            f.set_cell(key, key % 3, 1 << 16, caps);
        }
        s
    }

    proptest! {
        /// Counting changes neither which entry runs next nor when, round
        /// robin or by weight, and a count is the sum of the slices since
        /// the first question, whichever way an entry was put back.
        #[test]
        fn counts_are_the_slices_and_change_nothing(
            cpus in 1usize..4,
            weights in any::<bool>(),
            asked in proptest::collection::vec(any::<bool>(), 1..12),
            slices in proptest::collection::vec(
                (0usize..4, 1..S / 100, any::<bool>(), any::<bool>()), 1..200),
        ) {
            let entries = asked.len() as u32;
            let make = || match weights {
                true => by_weight(cpus, entries),
                false => Scheduler::switchable(cpus),
            };
            let (mut with, mut without) = (make(), make());
            for key in 0..entries {
                prop_assert_eq!(with.place(key), without.place(key));
            }
            for (key, _) in asked.iter().enumerate().filter(|(_, a)| **a) {
                prop_assert_eq!(with.count(key as u32, 0, true), None);
            }
            prop_assert_eq!(with.takes_slices(), weights || asked.contains(&true));
            prop_assert_eq!(without.takes_slices(), weights);
            let mut ran = alloc::vec![0; asked.len()];
            let mut now = 0;
            for (cpu, ns, apart, sleeps) in slices {
                let cpu = cpu % cpus;
                let (a, b) = (with.next(cpu, now), without.next(cpu, now));
                prop_assert_eq!(a, b);
                now += ns;
                let Some(e) = a else { continue };
                ran[e as usize] += ns;
                for s in [&mut with, &mut without] {
                    if !apart {
                        s.requeue_charged(cpu, e, || (ns, now));
                        continue;
                    }
                    s.charge(cpu, e, ns, now);
                    match sleeps {
                        true => s.sleep(e, now + ns),
                        false => _ = s.requeue(cpu, e),
                    }
                }
            }
            for (key, asked) in asked.iter().enumerate() {
                let count = Count { ns: ran[key], since: 0 };
                let ends = with.uncount(key as u32);
                prop_assert_eq!(ends, asked.then_some(count));
                prop_assert_eq!(with.uncount(key as u32), None);
            }
        }
    }

    /// An entry that ends takes its count with it: another with its number
    /// starts at nothing.
    #[test]
    fn a_count_leaves_with_its_entry() {
        let mut s: Scheduler<u32, Option<Fair>> = Scheduler::switchable(1);
        assert_eq!(s.count(1, 5, true), None);
        s.charge(0, 1, 7, 12);
        assert_eq!(s.count(1, 20, true), Some(Count { ns: 7, since: 5 }));
        assert_eq!(s.uncount(1), Some(Count { ns: 7, since: 5 }));
        s.charge(0, 1, 7, 30);
        assert_eq!(s.count(1, 30, true), None);
        assert_eq!(s.count(1, 31, true), Some(Count { ns: 0, since: 30 }));
    }

    /// Without room for one more, nothing is added and nothing starts: the
    /// time of an entry stays unknown, and that of those counted is known.
    #[test]
    fn no_count_starts_without_room() {
        let mut s: Scheduler<u32, Option<Fair>> = Scheduler::switchable(1);
        assert_eq!(s.count(1, 0, false), None);
        assert!(!s.takes_slices(), "nobody counts");
        assert_eq!(s.counting(0), None);
        assert_eq!(s.count(1, 5, true), None);
        assert_eq!(s.count(2, 6, false), None);
        s.charge(0, 1, 7, 12);
        s.charge(0, 2, 7, 19);
        assert_eq!(s.count(1, 20, false), Some(Count { ns: 7, since: 5 }));
        assert_eq!(s.uncount(2), None);
        assert_eq!(s.counting(20), Some(5));
    }

    /// An entry known by another number later counts from then on, with no
    /// question, while the counts it knew are the same ones.
    #[test]
    fn a_count_goes_on_under_another_number() {
        let mut s: Scheduler<u32, Option<Fair>> = Scheduler::switchable(1);
        assert!(!s.count_on(2, 0, 0), "nobody counts");
        s.count(1, 5, true);
        let start = s.counts_start().expect("started");
        assert!(s.count_on(2, KEEP_NS, start));
        s.charge(0, 2, 7, KEEP_NS + 4);
        assert!(s.takes_slices(), "until ten minutes after the question");
        assert_eq!(s.counting(KEEP_NS + 5), None);
        assert_eq!(s.counts_start(), None);
        s.count(1, KEEP_NS + 6, true);
        assert!(!s.count_on(2, KEEP_NS + 7, start), "others go on");
        assert_eq!(s.uncount(2), None);
    }

    /// Ten minutes without a question stop the count at the next slice, or
    /// at the next question; one before then does not.
    #[test]
    fn a_count_stops_without_questions() {
        for weights in [false, true] {
            let mut s = match weights {
                true => by_weight(1, 2),
                false => Scheduler::switchable(1),
            };
            assert_eq!(s.count(1, 0, true), None);
            s.charge(0, 1, 3, KEEP_NS - 1);
            // A question about another keeps it all.
            assert_eq!(s.count(0, KEEP_NS - 1, true), None);
            s.requeue_charged(0, 1, || (4, 2 * KEEP_NS - 2));
            assert_eq!(s.next(0, 2 * KEEP_NS - 2), Some(1));
            assert!(s.stopped_counts().is_none());
            // The slice that finds out counts no more.
            s.requeue_charged(0, 1, || (5, 2 * KEEP_NS - 1));
            assert_eq!(s.takes_slices(), weights, "nobody counts now");
            assert_eq!(s.uncount(1), None);
            let stopped = s.stopped_counts().expect("moved aside");
            assert_eq!(stopped.map(|c| c.ns).collect::<Vec<_>>(), [0, 7]);
            assert!(s.stopped_counts().is_none());

            // No slice ended since: the question finds out.
            assert_eq!(s.count(1, 3 * KEEP_NS, true), None);
            s.charge(0, 1, 9, 3 * KEEP_NS + 9);
            assert_eq!(s.count(1, 4 * KEEP_NS, true), None);
            assert!(s.stopped_counts().is_some());
        }
    }

    /// While the stopped counts still wait to be freed, the next ones do not
    /// stop: none is freed under the caller's lock.
    #[test]
    fn stopped_counts_are_never_freed_here() {
        let mut s: Scheduler<u32, Option<Fair>> = Scheduler::switchable(1);
        s.count(1, 0, true);
        s.count(1, KEEP_NS, true);
        s.charge(0, 1, 9, 2 * KEEP_NS);
        assert_eq!(s.uncount(1).map(|c| c.ns), Some(9));
        assert_eq!(s.stopped_counts().map(Iterator::count), Some(1));
        s.charge(0, 1, 9, 2 * KEEP_NS + 1);
        assert!(!s.takes_slices());
    }

    /// With 65,000 counted, a slice, a question about one more and an end
    /// look at the entries of the nodes on their way (design D2: at most 7
    /// nodes of 11), and stopping at none.
    #[test]
    fn a_count_looks_at_few_entries() {
        let mut s: Scheduler<u32, Option<Fair>> = Scheduler::switchable(1);
        for key in 0..65_000 {
            s.count(key * 2, 0, true);
        }
        let looks = |f: &mut dyn FnMut()| {
            LOOKS.set(0);
            f();
            LOOKS.get()
        };
        for key in [0, 64_998, 129_998] {
            assert!(looks(&mut || s.charge(0, key, 1, 1)) <= 77);
            assert!(looks(&mut || _ = s.uncount(key)) <= 77);
            // Looked up, then put in.
            assert!(looks(&mut || _ = s.count(key + 1, 1, true)) <= 2 * 77);
        }
        assert_eq!(looks(&mut || s.charge(0, 2, 1, 2 * KEEP_NS)), 0);
        assert!(s.stopped_counts().is_some());
    }
}
