//! How often the cells of a domain may do what slows the whole machine
//! (design D3 of `trap-bus-locks`). The time is passed in.

use alloc::vec::Vec;

/// The cells that did it lately.
#[derive(Debug, Default)]
pub struct Rests(Vec<Rest>);

#[derive(Debug)]
struct Rest {
    domain: u32,
    cell: u32,
    /// From when on the cell may do it again.
    until: u64,
}

impl Rests {
    /// None.
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// Cell `cell` of `domain` did it at `now`. Until when the thread that
    /// did rests, if it does: until what the cell did before is paid for. Each
    /// time costs the cell `ns`, times the cells of its domain that still pay.
    /// So a domain does it once every `ns` in the long run, whatever its cells
    /// and threads, and no cell waits for what another has run up.
    pub fn next(&mut self, domain: u32, cell: u32, now: u64, ns: u64) -> Option<u64> {
        self.0.retain(|r| r.until > now);
        let paying = self.0.iter().filter(|r| r.domain == domain).count() as u64;
        if let Some(r) = self.0.iter_mut().find(|r| r.cell == cell) {
            let until = r.until;
            r.until = until.saturating_add(ns.saturating_mul(paying));
            return Some(until);
        }
        let until = now.saturating_add(ns.saturating_mul(paying + 1));
        if self.0.try_reserve(1).is_err() {
            // Nothing keeps what it owes: it pays now.
            return Some(until);
        }
        self.0.push(Rest {
            domain,
            cell,
            until,
        });
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How often each of `cells` does it until `end`, each as soon as it may,
    /// all in `domain`.
    fn greedy(rests: &mut Rests, domain: u32, cells: core::ops::Range<u32>, end: u64) -> Vec<u64> {
        let mut from = alloc::vec![0; cells.len()];
        let mut done = alloc::vec![0; cells.len()];
        while let Some((i, &now)) = from.iter().enumerate().min_by_key(|(_, t)| **t)
            && now < end
        {
            done[i] += 1;
            from[i] = rests
                .next(domain, cells.start + i as u32, now, 1000)
                .unwrap_or(now + 1);
        }
        done
    }

    #[test]
    fn a_rare_one_costs_nothing_and_a_cell_s_threads_rest_in_turn() {
        let mut rests = Rests::new();
        for i in 1..5 {
            assert_eq!(rests.next(1, 7, i * 50, 50), None, "rare");
        }
        assert_eq!(rests.next(1, 7, 201, 50), Some(250));
        assert_eq!(rests.next(1, 7, 202, 50), Some(300), "after the other's");
        assert_eq!(rests.next(1, 7, 1_000, 50), None, "nothing owed");
    }

    #[test]
    fn a_domain_does_no_more_with_many_cells() {
        for cells in [1, 2, 8, 64] {
            let done = greedy(&mut Rests::new(), 1, 0..cells, 1_000_000);
            let all: u64 = done.iter().sum();
            // Once each for nothing, and once more as they come to pay.
            assert!(all <= 1000 + 2 * u64::from(cells), "{all} by {cells}");
            let (min, max) = (done.iter().min(), done.iter().max());
            assert!(max.unwrap() - min.unwrap() <= 2, "alike: {done:?}");
        }
    }

    #[test]
    fn a_cell_waits_for_no_other_s_debt() {
        let mut rests = Rests::new();
        for _ in 0..500 {
            rests.next(1, 7, 0, 50);
        }
        assert_eq!(rests.next(1, 8, 0, 50), None);
        assert_eq!(rests.next(1, 8, 1, 50), Some(100), "two pay");
        assert_eq!(rests.next(2, 9, 1, 50), None);
        assert_eq!(rests.next(2, 9, 2, 50), Some(51), "another domain");
    }
}
