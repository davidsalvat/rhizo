//! What may wait for a parent, and which ended cells are forgotten (change
//! `bound-waiting-loads`).

use super::*;

fn may(t: &Tree, parent: u32, bytes: u64, waiting: &[(u32, u64)]) -> Result<(), Waits> {
    t.may_wait(parent, Limits::ZERO, bytes, waiting.iter().copied())
}

/// The parent's free budget bounds how many wait for it and their bytes; a
/// parent without limits has none waiting.
#[test]
fn what_waits_fits_the_parents_free_budget() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(10 * MIB, 3)), 0).unwrap();
    t.add_child(2, 1, spec(limits(4 * MIB, 0)), Actor::Host, &none)
        .unwrap();
    t.add_root(9, Spec::default(), 0).unwrap();
    assert_eq!(may(&t, 1, MIB, &[(1, MIB)]), Ok(()));
    assert_eq!(
        may(&t, 1, MIB, &[(1, MIB), (1, MIB)]),
        Err(Waits::Cells {
            cell: 1,
            own: true,
            room: 2,
            waiting: 2
        })
    );
    let full = |room| {
        Err(Waits::Memory {
            cell: 1,
            own: true,
            room,
            waiting: 3 * MIB,
        })
    };
    assert_eq!(may(&t, 1, 3 * MIB, &[(1, 3 * MIB)]), Ok(()));
    assert_eq!(may(&t, 1, 3 * MIB + 1, &[(1, 3 * MIB)]), full(6 * MIB));
    let used = limits(MIB, 0);
    assert_eq!(
        t.may_wait(1, used, 3 * MIB, [(1, 3 * MIB)].into_iter()),
        full(5 * MIB)
    );
    // What waits elsewhere is not its own.
    assert_eq!(may(&t, 1, MIB, &[(9, 100 * MIB), (9, 100 * MIB)]), Ok(()));
    assert_eq!(may(&t, 9, 1, &[]), Err(Waits::Refused(Error::Unlimited)));
    assert_eq!(may(&t, 7, 1, &[]), Err(Waits::Refused(Error::NotFound)));
}

/// A child started while cells wait has room of its own, but what waits in
/// its ancestors' subtrees fits their limits, at every depth.
#[test]
fn what_waits_below_fits_every_ancestor() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(10 * MIB, 8)), 0).unwrap();
    let mut waiting = vec![(1, 10 * MIB)];
    t.add_child(2, 1, spec(limits(10 * MIB, 5)), Actor::Host, &none)
        .unwrap();
    t.add_child(3, 2, spec(limits(10 * MIB, 4)), Actor::Host, &none)
        .unwrap();
    let above = |cell, waiting| {
        Err(Waits::Memory {
            cell,
            own: false,
            room: 10 * MIB,
            waiting,
        })
    };
    assert_eq!(may(&t, 3, MIB, &waiting), above(1, 10 * MIB));
    waiting = vec![(2, 4 * MIB), (3, 5 * MIB), (2, MIB)];
    assert_eq!(may(&t, 3, MIB, &waiting), above(2, 10 * MIB));
    // The number of cells too: 5 below cell 2, and none of them its own.
    let small = [(3, 1), (3, 1), (3, 1), (2, 1), (2, 1)];
    assert_eq!(
        may(&t, 3, 1, &small),
        Err(Waits::Cells {
            cell: 2,
            own: false,
            room: 5,
            waiting: 5
        })
    );
}

/// `rows` in the order they ended, those forgotten past `max` left out.
fn kept(rows: &[(u32, usize)], max: (usize, usize)) -> Vec<(u32, usize)> {
    let gone = forgotten(rows, max).unwrap();
    let left = rows.iter().enumerate().filter(|(i, _)| !gone.contains(i));
    left.map(|(_, r)| *r).collect()
}

/// A quiet domain keeps its row while another ends cell after cell, and
/// the busy one loses those that ended first.
#[test]
fn the_domain_with_the_most_rows_loses_its_oldest() {
    let mut rows = vec![(7, 3)];
    for n in 0..110 {
        rows.push((8, n));
        rows = kept(&rows, (100, 1 << 20));
    }
    assert_eq!(rows.len(), 100);
    assert_eq!(rows[..2], [(7, 3), (8, 11)]);
    // As many of each: the one that ended first goes.
    let even: Vec<_> = (0..102).map(|n| (n % 2, 0)).collect();
    assert_eq!(forgotten(&even, (100, 0)), Ok(vec![0, 1]));
}

/// Past the bytes, the domain with the most output loses, and a row
/// without output is not lost for it.
#[test]
fn the_domain_with_the_most_output_loses_it() {
    let rows = [(1, 25), (2, 0), (2, 25), (2, 25), (2, 25), (2, 1)];
    assert_eq!(forgotten(&rows[..5], (9, 100)), Ok(vec![]));
    assert_eq!(forgotten(&rows, (9, 100)), Ok(vec![2]));
}

proptest! {
    /// Forgetting all at once is forgetting one row after another by the
    /// rule, until both bounds hold.
    #[test]
    fn forgetting_follows_the_rule(
        rows in proptest::collection::vec((0u32..5, 0usize..12), 0..60),
        max in (0usize..40, 0usize..200),
    ) {
        let mut left = rows.clone();
        while left.len() > max.0 {
            let count = |d| left.iter().filter(|r| r.0 == d).count();
            let most = (0..5).map(count).max();
            let first = left.iter().position(|r| Some(count(r.0)) == most).unwrap();
            left.remove(first);
        }
        while left.iter().map(|r| r.1).sum::<usize>() > max.1 {
            let held = |d| left.iter().filter(|r| r.0 == d).map(|r| r.1).sum::<usize>();
            let most = (0..5).map(held).max();
            let first = left.iter().position(|r| r.1 > 0 && Some(held(r.0)) == most);
            left.remove(first.unwrap());
        }
        prop_assert_eq!(kept(&rows, max), left);
    }
}
