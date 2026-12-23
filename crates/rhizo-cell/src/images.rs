//! Which executables stay loaded (design D3 of `add-image-cache`): a few,
//! by image, the least recently used of those `spare` names dropped first
//! (design D1 of `keep-mapped-images`).

/// An executable: its address and length (images are `'static`, so the
/// pair names one image for as long as the kernel runs).
pub type Key = (u64, u64);

/// Up to `N` loaded spaces (the roots of their hierarchies) by image, in
/// order of use, the most recent last.
#[derive(Debug)]
pub struct Images<const N: usize> {
    slots: [(Key, u64); N],
    len: usize,
}

impl<const N: usize> Images<N> {
    /// No image loaded.
    pub const fn new() -> Self {
        Self {
            slots: [((0, 0), 0); N],
            len: 0,
        }
    }

    /// The space loaded for `key`, which becomes the most recently used.
    pub fn get(&mut self, key: Key) -> Option<u64> {
        let i = self.slots[..self.len].iter().position(|s| s.0 == key)?;
        self.slots[i..self.len].rotate_left(1);
        Some(self.slots[self.len - 1].1)
    }

    /// Adds `root` as the space of `key` (not loaded yet), the most
    /// recently used; returns the space it pushes out when full: one that
    /// is `spare`, or the least recently used if none is.
    pub fn insert(&mut self, key: Key, root: u64, spare: impl FnMut(u64) -> bool) -> Option<u64> {
        let out =
            (self.len == N).then(|| self.pop_spare(spare).unwrap_or_else(|| self.remove_at(0)));
        self.slots[self.len] = (key, root);
        self.len += 1;
        out
    }

    /// Takes the space of `key` out.
    pub fn remove(&mut self, key: Key) -> Option<u64> {
        let i = self.slots[..self.len].iter().position(|s| s.0 == key)?;
        Some(self.remove_at(i))
    }

    /// The spaces loaded, in no particular order.
    pub fn roots(&self) -> impl Iterator<Item = u64> + '_ {
        self.slots[..self.len].iter().map(|s| s.1)
    }

    /// The images loaded, in order of use, the most recent last.
    pub fn keys(&self) -> impl Iterator<Item = Key> + '_ {
        self.slots[..self.len].iter().map(|s| s.0)
    }

    /// Takes out the least recently used space that is `spare`.
    fn pop_spare(&mut self, mut spare: impl FnMut(u64) -> bool) -> Option<u64> {
        let i = self.slots[..self.len].iter().position(|s| spare(s.1))?;
        Some(self.remove_at(i))
    }

    /// Takes out every space that is `spare`, asked once of each, and gives
    /// it to `out`; returns whether there was one.
    pub fn take_spare(
        &mut self,
        mut spare: impl FnMut(u64) -> bool,
        mut out: impl FnMut(u64),
    ) -> bool {
        let before = self.len;
        for _ in 0..before {
            // What stays goes round to the end: the order is kept.
            let slot = self.slots[0];
            self.remove_at(0);
            if spare(slot.1) {
                out(slot.1);
            } else {
                self.slots[self.len] = slot;
                self.len += 1;
            }
        }
        self.len < before
    }

    fn remove_at(&mut self, i: usize) -> u64 {
        let root = self.slots[i].1;
        self.slots[i..self.len].rotate_left(1);
        self.len -= 1;
        root
    }
}

impl<const N: usize> Default for Images<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn least_recently_used_goes_first() {
        let any = |_| true;
        let mut images = Images::<3>::new();
        assert_eq!(images.get((1, 10)), None);
        for (n, root) in [(1, 0x1000), (2, 0x2000), (3, 0x3000)] {
            assert_eq!(images.insert((n, 10), root, any), None);
        }
        assert_eq!(images.get((1, 10)), Some(0x1000), "1 is now the newest");
        assert_eq!(images.get((1, 11)), None, "the length is part of the key");
        assert_eq!(images.insert((4, 10), 0x4000, any), Some(0x2000));
        let keys: Vec<Key> = images.keys().collect();
        assert_eq!(keys, [(3, 10), (1, 10), (4, 10)], "in order of use");
        let mut roots: Vec<u64> = images.roots().collect();
        roots.sort_unstable();
        assert_eq!(roots, [0x1000, 0x3000, 0x4000]);
        assert_eq!(images.get((2, 10)), None);
        assert_eq!(images.remove((3, 10)), Some(0x3000));
        assert_eq!(images.remove((3, 10)), None);
        assert_eq!(images.pop_spare(any), Some(0x1000));
        assert_eq!(images.pop_spare(any), Some(0x4000));
        assert_eq!(images.pop_spare(any), None);
        assert_eq!(images.insert((5, 10), 0x5000, any), None);
        assert_eq!(images.get((5, 10)), Some(0x5000));
    }

    #[test]
    fn what_is_not_spare_goes_last() {
        let mut images = Images::<2>::new();
        images.insert((1, 10), 0x1000, |_| true);
        images.insert((2, 10), 0x2000, |_| true);
        assert_eq!(images.pop_spare(|_| false), None);
        let out = images.insert((3, 10), 0x3000, |root| root != 0x1000);
        assert_eq!(out, Some(0x2000), "the oldest is not spare");
        let out = images.insert((4, 10), 0x4000, |_| false);
        assert_eq!(out, Some(0x1000), "none is: the oldest");
        assert_eq!(images.pop_spare(|root| root == 0x4000), Some(0x4000));
        assert_eq!(images.pop_spare(|_| true), Some(0x3000));
    }

    #[test]
    fn spare_spaces_go_at_once_and_the_rest_keep_their_order() {
        let mut images = Images::<4>::new();
        for n in 1..=4 {
            images.insert((n, 10), n << 12, |_| true);
        }
        let (mut asked, mut out) = (Vec::new(), Vec::new());
        let even = |root: u64| (root >> 12).is_multiple_of(2);
        let any = images.take_spare(
            |root| {
                asked.push(root);
                even(root)
            },
            |root| out.push(root),
        );
        assert!(any);
        assert_eq!(asked, [0x1000, 0x2000, 0x3000, 0x4000], "once each");
        assert_eq!(out, [0x2000, 0x4000]);
        let keys: Vec<Key> = images.keys().collect();
        assert_eq!(keys, [(1, 10), (3, 10)]);
        assert!(!images.take_spare(even, |_| panic!("none is spare")));
    }
}
