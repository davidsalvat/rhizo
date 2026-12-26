use super::*;
use crate::{Actor, Ended, Limits, Spec};
use proptest::prelude::*;

const MIB: u64 = 1 << 20;
/// The walk's top, under root 1 beside cell 3.
const TOP: u32 = 2;

fn none(_: u32) -> Limits {
    Limits::ZERO
}

fn fresh() -> impl FnMut() -> u32 {
    let mut next = 1000;
    move || {
        next += 1;
        next
    }
}

/// A cell of a random subtree: under the `parent`-th cell made so far
/// (the top first), `promote` or `cascade`, its weight, and its CPU cap
/// if it has one of its own.
type Shape = (prop::sample::Index, bool, u16, Option<u32>);

/// Root 1 holding the top and a sibling of it, and the subtree `shape`
/// under the top, each cell carved a quarter of its parent's free budget
/// (one that would get nothing is left out). Returns the cells under the
/// top, the top first.
fn tree(shape: &[Shape], top_cap: Option<u32>) -> (Tree, Vec<u32>) {
    let mut t = Tree::new();
    let limits = |memory, cells| Limits {
        memory,
        cpu_ns: u64::MAX,
        sockets: 0,
        cells,
    };
    let root = Spec {
        limits: limits(1 << 40, 4096),
        cpu_max: 8000,
        ..Spec::default()
    };
    t.add_root(1, root, 0).unwrap();
    let top = Spec {
        limits: limits(1 << 38, 1024),
        cpu_max: top_cap.unwrap_or(8000),
        ..Spec::default()
    };
    t.add_child(TOP, 1, top, Actor::Host, &none).unwrap();
    let sibling = Spec {
        limits: limits(1 << 30, 0),
        cpu_max: 8000,
        ..Spec::default()
    };
    t.add_child(3, 1, sibling, Actor::Host, &none).unwrap();
    let mut cells = vec![TOP];
    for (i, &(parent, promote, weight, cap)) in shape.iter().enumerate() {
        let parent = cells[parent.index(cells.len())];
        let free = t.free_budget(parent, Limits::ZERO).unwrap();
        let theirs = t.get(parent).unwrap().cpu_max();
        let s = Spec {
            limits: limits(free.memory / 4, free.cells / 4),
            on_parent_end: match promote {
                true => OnParentEnd::Promote,
                false => OnParentEnd::Cascade,
            },
            weight,
            cpu_max: cap.map_or(theirs, |c| c.min(theirs)),
            ..Spec::default()
        };
        let id = 10 + i as u32;
        if free.cells > 0 && t.add_child(id, parent, s, Actor::Host, &none).is_ok() {
            cells.push(id);
        }
    }
    t.check().unwrap();
    (t, cells)
}

fn shape() -> impl Strategy<Value = Vec<Shape>> {
    let cell = (
        any::<prop::sample::Index>(),
        prop::bool::weighted(0.3),
        1u16..=400,
        prop::option::weighted(0.3, 1u32..=8000),
    );
    proptest::collection::vec(cell, 0..40)
}

/// The cells of `top`'s subtree, the top first.
fn below(t: &Tree, top: u32) -> Vec<u32> {
    t.subtree(top).unwrap()
}

/// Runs a walk of `kind` from `top`, sealed and marked, acting as the
/// kernel would on the tree alone, and before each act lets the cell the
/// next `deaths` names (among those of the subtree that live and were not
/// acted on) die. Returns the acts in order and the last removal's result.
fn run(t: &mut Tree, kind: Kind, deaths: &[prop::sample::Index]) -> (Vec<Act>, Ended) {
    let mut f = fresh();
    t.seal(TOP).unwrap();
    t.mark(TOP).unwrap();
    if kind == Kind::End {
        assert_eq!(
            t.end(TOP, 0, &mut f),
            Ok(Ended::default()),
            "the cell that ended"
        );
    }
    let mut walk = Walk::new(t, TOP, kind).unwrap();
    let (mut acts, mut last, mut deaths) = (Vec::new(), Ended::default(), deaths.iter());
    let mut done = std::collections::BTreeSet::new();
    while let Some(act) = walk.next(t) {
        if let Some(d) = deaths.next() {
            let alive: Vec<u32> = below(t, TOP)
                .into_iter()
                .filter(|&c| !t.get(c).unwrap().is_dead() && !done.contains(&c))
                .collect();
            if !alive.is_empty() {
                let c = alive[d.index(alive.len())];
                assert_eq!(t.end(c, 0, &mut f), Ok(Ended::default()), "{c} dies");
                if act == Act::End(c) || act == Act::Suspend(c) {
                    // The cursor sees it dead from the next call on.
                    acts.push(act);
                    continue;
                }
            }
        }
        match act {
            Act::End(c) => {
                assert!(!t.get(c).unwrap().is_dead());
                assert_eq!(t.end(c, 0, &mut f), Ok(Ended::default()));
            }
            Act::Remove(c) => {
                assert!(t.get(c).unwrap().is_dead());
                last = t.end(c, 0, &mut f).unwrap();
            }
            Act::Suspend(c) | Act::Settle(c) => {
                assert!(done.insert(c), "{c} acted on twice");
            }
        }
        acts.push(act);
        t.check().unwrap();
    }
    (acts, last)
}

proptest! {
    /// Design D2 of `tree-in-parts`, decided by the coordinator: an end
    /// walk with nothing else between its parts leaves the tree one end
    /// leaves today, and reports the same cells gone, promoted and
    /// unfit; the promoted cells are the tops of the walks that go on
    /// over them.
    #[test]
    fn an_end_walk_ends_as_one_end(s in shape(), cap in prop::option::of(1u32..=8000)) {
        let (mut t, _) = tree(&s, cap);
        let mut today = t.clone();
        let want = today.end(TOP, 0, &mut fresh()).unwrap();
        let (_, got) = run(&mut t, Kind::End, &[]);
        prop_assert_eq!(&got, &want);
        for &p in &got.promoted {
            prop_assert!(t.get(p).unwrap().is_sealed(), "{} sealed", p);
            t.clear(p).unwrap();
        }
        prop_assert_eq!(t, today);
    }

    /// Every cell of the subtree is acted on once, after every cell below
    /// it, whatever cells die meanwhile; a kill leaves nothing of it, an
    /// end leaves only what it promoted, sealed, with the dead nodes that
    /// went with it; a suspend leaves every node.
    #[test]
    fn a_walk_comes_to_each_cell_once_children_first(
        s in shape(),
        kind in prop_oneof![Just(Kind::Kill), Just(Kind::Suspend), Just(Kind::End)],
        deaths in proptest::collection::vec(any::<prop::sample::Index>(), 0..20),
    ) {
        let (mut t, cells) = tree(&s, None);
        let before = t.clone();
        let (acts, last) = run(&mut t, kind, &deaths);
        // Where each cell was acted on last.
        let mut at = std::collections::BTreeMap::new();
        for (i, act) in acts.iter().enumerate() {
            let (Act::End(c) | Act::Remove(c) | Act::Suspend(c) | Act::Settle(c)) = *act;
            at.insert(c, i);
        }
        let promoted: Vec<u32> = last
            .promoted
            .iter()
            .flat_map(|&p| below(&t, p))
            .collect();
        for &c in &cells {
            if kind == Kind::End && promoted.contains(&c) {
                prop_assert!(!at.contains_key(&c), "{} walked into", c);
            } else if kind != Kind::End {
                prop_assert!(at.contains_key(&c), "{} not acted on", c);
            }
            if let Some(&i) = at.get(&c) {
                for child in before.children(c) {
                    if let Some(&j) = at.get(&child) {
                        prop_assert!(j < i, "{} after its parent {}", child, c);
                    }
                }
            }
        }
        match kind {
            Kind::Kill => prop_assert!(cells.iter().all(|&c| t.get(c).is_none())),
            Kind::Suspend => prop_assert!(cells.iter().all(|&c| t.get(c).is_some())),
            Kind::End => {
                prop_assert!(t.get(TOP).is_none());
                for &p in &last.promoted {
                    prop_assert!(t.get(p).unwrap().is_sealed());
                }
                for &c in &cells {
                    if let Some(n) = t.get(c) {
                        prop_assert!(promoted.contains(&c), "{} left behind", c);
                        prop_assert!(!n.is_dead() || t.closing_top(c).is_some());
                    }
                }
            }
        }
        t.check().unwrap();
    }
}

/// Dead nodes in a promoted subtree (design D2 of `tree-in-parts`): one at
/// its top, one in its middle, two in a line. They go with it, dead, and
/// keep their charges on its cells until the walk that goes on over it
/// ends them, which applies their own children's policies.
#[test]
fn dead_nodes_go_with_a_promoted_subtree() {
    let mut f = fresh();
    let mut t = Tree::new();
    let l = |memory, cells| Limits {
        memory,
        cpu_ns: u64::MAX,
        sockets: 0,
        cells,
    };
    let spec = |memory, cells, policy| Spec {
        limits: l(memory, cells),
        on_parent_end: policy,
        ..Spec::default()
    };
    let (c, p) = (OnParentEnd::Cascade, OnParentEnd::Promote);
    t.add_root(1, spec(1024 * MIB, 64, c), 0).unwrap();
    t.add_child(TOP, 1, spec(512 * MIB, 32, c), Actor::Host, &none)
        .unwrap();
    // 20 (promote, dies) > 21 (cascade); 30 (promote) > 31 (cascade, dies)
    // > 32; 40 (promote) > 41 (dies) > 42 (dies) > 43.
    let add = |t: &mut Tree, id, parent, cells, policy| {
        t.add_child(
            id,
            parent,
            spec(16 * MIB, cells, policy),
            Actor::Host,
            &none,
        )
        .unwrap()
    };
    add(&mut t, 20, TOP, 1, p);
    add(&mut t, 21, 20, 0, c);
    add(&mut t, 30, TOP, 2, p);
    add(&mut t, 31, 30, 1, c);
    add(&mut t, 32, 31, 0, c);
    add(&mut t, 40, TOP, 3, p);
    add(&mut t, 41, 40, 2, c);
    add(&mut t, 42, 41, 1, c);
    add(&mut t, 43, 42, 0, c);
    t.seal(TOP).unwrap();
    t.mark(TOP).unwrap();
    for id in [TOP, 20, 31, 41, 42] {
        assert_eq!(t.end(id, 0, &mut f), Ok(Ended::default()));
    }
    let free: Vec<_> = [20, 30, 40].map(|p| t.free_budget(p, Limits::ZERO)).into();
    // Nothing to end outside the promoted subtrees: the walk removes its
    // top at once.
    let mut walk = Walk::new(&t, TOP, Kind::End).unwrap();
    assert_eq!(walk.next(&t), Some(Act::Remove(TOP)));
    let ended = t.end(TOP, 0, &mut f).unwrap();
    assert_eq!(walk.next(&t), None);
    let mut kept = ended.promoted.clone();
    kept.sort_unstable();
    assert_eq!(kept, [20, 30, 40]);
    assert_eq!(ended.gone, []);
    for (p, free) in [20, 30, 40].into_iter().zip(free) {
        let n = t.get(p).unwrap();
        assert!(n.is_sealed() && n.is_closing(), "{p} the top of a walk");
        assert_eq!(t.free_budget(p, Limits::ZERO), free, "{p}: charges kept");
    }
    for d in [20, 31, 41, 42] {
        assert!(t.get(d).unwrap().is_dead(), "{d} went with it, dead");
    }
    t.check().unwrap();
    // The walks that go on over them end what is below each dead node,
    // then remove it, which applies its children's policies.
    let mut walk_from = |t: &mut Tree, top: u32| {
        let mut walk = Walk::new(t, top, Kind::End).unwrap();
        let mut gone = Vec::new();
        while let Some(act) = walk.next(t) {
            match act {
                Act::End(c) => assert_eq!(t.end(c, 0, &mut f), Ok(Ended::default())),
                Act::Remove(c) => gone = t.end(c, 0, &mut f).unwrap().gone,
                a => panic!("{a:?} in an end walk"),
            }
            t.check().unwrap();
        }
        gone.sort_unstable();
        gone
    };
    assert_eq!(walk_from(&mut t, 20), [21], "at the top");
    assert_eq!(walk_from(&mut t, 31), [32], "in the middle");
    assert_eq!(walk_from(&mut t, 41), [42, 43], "two in a line");
    for p in [30, 40] {
        assert_eq!(t.children(p).count(), 0);
        t.clear(p).unwrap();
    }
    assert_eq!(t.closing_top(30), None);
    t.check().unwrap();
}
