//! Exclusive CPU sets (design D17 of `add-cell-hierarchy`): CPUs given to
//! one domain, which runs only there and which no other domain runs on.
//! The CPUs fall into classes: each set is one, and the CPUs no set holds
//! (the shared CPUs, the boot CPU always among them) are another. An entry
//! runs only on its class's CPUs, so it is queued only on their queues, and
//! a CPU takes, steals and balances only within its class.

use crate::fair::Room;
use alloc::vec::Vec;

/// Every CPU of a machine with `cpus` CPUs (at most 64).
fn all(cpus: usize) -> u64 {
    match cpus {
        64.. => u64::MAX,
        n => (1 << n) - 1,
    }
}

/// The classes of the CPUs and the class of every entry of a domain with a
/// set; an entry it does not name runs on the shared CPUs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sets {
    /// Per CPU: the CPUs of its class (bit `n` for CPU `n`).
    peers: Vec<u64>,
    /// The entries of domains with a set, by key, sorted: their set.
    keys: Vec<(u32, u64)>,
    /// The CPUs no set holds.
    shared: u64,
}

impl Sets {
    /// Whether a domain may get `set` on a machine of `cpus` CPUs whose
    /// other domains' sets hold `taken`: at least one CPU, only CPUs that
    /// exist, never the boot CPU (CPU 0, busy with the host's work), none
    /// another set holds, and leaving another CPU shared beside the boot
    /// CPU.
    pub fn fits(cpus: usize, taken: u64, set: u64) -> bool {
        let left = all(cpus) & !1 & !taken & !set;
        set != 0 && set & 1 == 0 && set & !all(cpus) == 0 && set & taken == 0 && left != 0
    }

    /// The sets on `cpus` CPUs of the entries `keys` names (an entry's key
    /// and its domain's set, in any order; equal sets are one domain's);
    /// `None` when no set is left. A set that does not [`fit`](Self::fits)
    /// beside those of lower keys is ignored, its entries on the shared
    /// CPUs: the host never gives one.
    pub fn new(cpus: usize, mut keys: Vec<(u32, u64)>) -> Option<Self> {
        keys.sort_unstable();
        let mut taken: Vec<u64> = Vec::new();
        keys.retain(|&(_, set)| {
            if taken.contains(&set) {
                return true;
            }
            let fits = Self::fits(cpus, taken.iter().fold(0, |t, s| t | s), set);
            if fits {
                taken.push(set);
            }
            fits
        });
        if taken.is_empty() {
            return None;
        }
        let shared = all(cpus) & !taken.iter().fold(0, |t, s| t | s);
        let peers = (0..cpus)
            .map(|c| {
                let set = taken.iter().find(|&&s| s & 1 << c != 0);
                set.copied().unwrap_or(shared)
            })
            .collect();
        Some(Self {
            peers,
            keys,
            shared,
        })
    }

    /// Room for `more` entries of domains with a set.
    pub fn room(&mut self, room: &mut Room, more: usize) {
        let n = self.keys.len() + more;
        room.vec(&mut self.keys, n);
    }

    /// The entries `keys`, each named once, are of the domain with `set`
    /// from now on, or of one without (`None`): those come to a set take of
    /// the memory [`room`](Self::room) took. Those queued may be where they
    /// may not run now ([`Scheduler::refit`]).
    ///
    /// [`Scheduler::refit`]: crate::Scheduler::refit
    pub fn give(&mut self, keys: impl Iterator<Item = u32>, set: Option<u64>) {
        let (known, mut left) = (self.keys.len(), None);
        let mut more = false;
        for key in keys {
            match (self.keys[..known].binary_search_by_key(&key, |e| e.0), set) {
                (Ok(i), Some(set)) => self.keys[i].1 = set,
                (Ok(i), None) => {
                    // The empty set: gone below.
                    self.keys[i].1 = 0;
                    more |= left.replace(i).is_some();
                }
                (Err(_), Some(set)) => self.keys.push((key, set)),
                (Err(_), None) => {}
            }
        }
        match (left, self.keys.len() - known) {
            // One alone, as most often, looks at no other.
            (Some(i), _) if !more => drop(self.keys.remove(i)),
            (Some(_), _) => self.keys.retain(|e| e.1 != 0),
            (None, 0) => {}
            (None, 1) => {
                let to = self.keys[..known].partition_point(|e| e.0 < self.keys[known].0);
                self.keys[to..].rotate_right(1);
            }
            (None, _) => self.keys.sort_unstable(),
        }
    }

    /// The domain with `set` is gone: its CPUs are shared again, and so are
    /// entries still there. Whether another set is left.
    pub fn free(&mut self, set: u64) -> bool {
        self.keys.retain(|e| e.1 != set);
        self.shared |= set;
        for (cpu, peers) in self.peers.iter_mut().enumerate() {
            if self.shared & 1 << cpu != 0 {
                *peers = self.shared;
            }
        }
        self.shared != all(self.peers.len())
    }

    /// Entry `old` is known by `new` from now on.
    pub fn rekey(&mut self, old: u32, new: u32) {
        if let Ok(i) = self.keys.binary_search_by_key(&old, |e| e.0) {
            let (_, set) = self.keys.remove(i);
            let to = self.keys.partition_point(|e| e.0 < new);
            self.keys.insert(to, (new, set));
        }
    }

    /// The CPUs the entry known by `key` may run on.
    pub fn allowed(&self, key: u32) -> u64 {
        match self.keys.binary_search_by_key(&key, |e| e.0) {
            Ok(i) => self.keys[i].1,
            Err(_) => self.shared,
        }
    }

    /// The CPUs of `cpu`'s class: those whose queues it takes from.
    pub fn peers(&self, cpu: usize) -> u64 {
        self.peers.get(cpu).copied().unwrap_or(self.shared)
    }

    /// The CPUs no set holds.
    pub fn shared(&self) -> u64 {
        self.shared
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use proptest::prelude::*;

    #[test]
    fn exclusive_sets_never_take_the_boot_cpu_absent_cpus_or_each_others() {
        assert!(Sets::fits(4, 0, 0b1100));
        assert!(!Sets::fits(4, 0, 0), "empty");
        assert!(!Sets::fits(4, 0, 0b0011), "the boot CPU");
        assert!(!Sets::fits(4, 0, 0b1_0000), "CPU 4 of 4");
        assert!(!Sets::fits(4, 0b0100, 0b1100), "overlaps another set");
        assert!(Sets::fits(4, 0b0100, 0b1000));
        assert!(!Sets::fits(4, 0, 0b1110), "no CPU shared but the boot CPU");
        assert!(!Sets::fits(4, 0b1000, 0b0110), "the same, with another set");
        assert!(Sets::fits(64, 0, 1 << 63));
        assert!(!Sets::fits(2, 0, 0b10), "two CPUs: nothing to give");
        assert!(!Sets::fits(1, 0, u64::MAX), "one CPU: nothing to give");
    }

    #[test]
    fn exclusive_sets_split_the_cpus_into_classes() {
        let s = Sets::new(6, alloc::vec![(9, 0b1100), (3, 0b1100), (4, 0b1_0000)]).unwrap();
        assert_eq!(s.shared(), 0b10_0011);
        assert_eq!(
            (0..6).map(|c| s.peers(c)).collect::<Vec<_>>(),
            [0b10_0011, 0b10_0011, 0b1100, 0b1100, 0b1_0000, 0b10_0011]
        );
        assert_eq!((s.allowed(3), s.allowed(9)), (0b1100, 0b1100));
        assert_eq!(s.allowed(4), 0b1_0000);
        assert_eq!(s.allowed(5), 0b10_0011, "no set: the shared CPUs");
    }

    proptest! {
        /// Entries that come to domains, leave them and get another name one
        /// after another, and domains that go: the sets are those made anew
        /// of what is left.
        #[test]
        fn exclusive_sets_told_are_those_made_anew(
            ops in proptest::collection::vec(
                (0u8..8, proptest::collection::btree_set(0u32..24, 1..6), 0usize..4), 1..60),
        ) {
            const SETS: [u64; 3] = [0b0010, 0b0100, 0b1000];
            const CPUS: usize = 5;
            // An entry of each set stays, so that none goes unless told.
            let stay = |i: usize| (100 + i as u32, SETS[i]);
            let mut live = alloc::vec![0, 1, 2];
            let mut want: BTreeMap<u32, u64> = (0..3).map(stay).collect();
            let mut sets = Sets::new(CPUS, want.clone().into_iter().collect()).unwrap();
            for (op, keys, to) in ops {
                let keys: Vec<u32> = keys.into_iter().collect();
                match op {
                    0..6 => {
                        let set = live.get(to).map(|&i: &usize| SETS[i]);
                        let mut room = Room::default();
                        sets.room(&mut room, keys.len());
                        room.take = true;
                        sets.room(&mut room, keys.len());
                        let had = sets.keys.capacity();
                        sets.give(keys.iter().copied(), set);
                        prop_assert_eq!(sets.keys.capacity(), had, "memory taken before");
                        for k in keys {
                            match set {
                                Some(set) => want.insert(k, set),
                                None => want.remove(&k),
                            };
                        }
                    }
                    6 => {
                        let (old, new) = (keys[0], 50 + keys[0]);
                        if want.contains_key(&new) {
                            continue;
                        }
                        sets.rekey(old, new);
                        if let Some(set) = want.remove(&old) {
                            want.insert(new, set);
                        }
                    }
                    _ if to < live.len() => {
                        let set = SETS[live.remove(to)];
                        want.retain(|_, s| *s != set);
                        prop_assert_eq!(sets.free(set), !live.is_empty());
                    }
                    _ => {}
                }
                let anew = Sets::new(CPUS, want.clone().into_iter().collect());
                let Some(anew) = anew else {
                    prop_assert_eq!(sets.shared(), all(CPUS));
                    break;
                };
                prop_assert_eq!(&sets, &anew);
            }
        }
    }

    #[test]
    fn exclusive_sets_that_do_not_fit_are_ignored() {
        // Key 2's set overlaps key 1's; key 3's holds the boot CPU.
        let s = Sets::new(4, alloc::vec![(2, 0b0110), (1, 0b1100), (3, 0b0001)]).unwrap();
        assert_eq!(s.allowed(1), 0b1100);
        assert_eq!((s.allowed(2), s.allowed(3)), (0b0011, 0b0011));
        assert_eq!(Sets::new(4, alloc::vec![(1, 0b0001)]), None);
        assert_eq!(Sets::new(4, Vec::new()), None);
    }
}
