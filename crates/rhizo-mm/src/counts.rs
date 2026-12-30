//! Changing the reference counts of frames next to each other, two counts a
//! word: a 2 MiB page has 512 of them (change `count-inherited-memory`).

/// One bit for each of at most 512 frames in a row.
pub type Bits = [u64; 8];

/// One in each of the two counts of a word.
const ONES: u64 = 1 << 32 | 1;

/// Adds a reference to each frame of `counts`, none of which is full: a
/// carry would go into its neighbour. The kernel's build fails if as many
/// cells as there may be could fill one (`CELLS_MAX`).
pub fn count_up(counts: &mut [u32]) {
    // SAFETY: any two `u32` are a `u64` and the other way round.
    let (head, words, tail) = unsafe { counts.align_to_mut::<u64>() };
    words.iter_mut().for_each(|two| *two += ONES);
    head.iter_mut().chain(tail).for_each(|n| *n += 1);
}

/// Drops one reference to each frame of `counts`, at most 512, which hold
/// the references beyond the first. Returns the frames that had no other.
pub fn count_down(counts: &mut [u32]) -> Bits {
    let mut last = Bits::default();
    let mut at = 0;
    while at < counts.len() {
        // Neighbours nearly always have the same count: eight at a time.
        // SAFETY: any two `u32` are a `u64` and the other way round.
        let (head, words, _) = unsafe { counts[at..].align_to_mut::<u64>() };
        // One by one: up to where words start, or the next eight.
        let mut singles = head.len();
        if singles == 0 {
            singles = 8;
            let mut same = 0;
            for eight in words.as_chunks_mut::<4>().0 {
                let [a, b, c, d] = *eight;
                if (a ^ b) | (a ^ c) | (a ^ d) | (a ^ a.rotate_left(32)) != 0 || a == 0 {
                    break;
                }
                *eight = [a - ONES; 4];
                same += 8;
            }
            at += same;
        }
        let end = counts.len().min(at + singles);
        for n in &mut counts[at..end] {
            match n.checked_sub(1) {
                Some(less) => *n = less,
                None => last[at / 64] |= 1 << (at % 64),
            }
            at += 1;
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// The same as counting one by one, for runs of equal counts and
        /// single ones, wherever the run starts and ends.
        #[test]
        fn runs_count_as_one_by_one(
            runs in prop::collection::vec((0u32..4, prop_oneof![1usize..4, 8usize..80]), 1..12),
            from in 0usize..3,
        ) {
            let mut counts: alloc::vec::Vec<u32> = runs
                .iter()
                .flat_map(|&(n, len)| core::iter::repeat_n(n, len))
                .take(512)
                .collect();
            let from = from.min(counts.len());
            let before = counts.clone();
            let last = count_down(&mut counts[from..]);
            for (i, (&was, &is)) in before.iter().zip(&counts).enumerate() {
                let gone = i >= from && last[(i - from) / 64] >> ((i - from) % 64) & 1 == 1;
                prop_assert_eq!(gone, i >= from && was == 0);
                prop_assert_eq!(is, if i < from { was } else { was.saturating_sub(1) });
            }
            count_up(&mut counts[from..]);
            for (i, (&was, &is)) in before.iter().zip(&counts).enumerate() {
                prop_assert_eq!(is, if i < from { was } else { was.max(1) });
            }
        }
    }
}
