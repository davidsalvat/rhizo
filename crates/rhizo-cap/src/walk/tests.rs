use super::*;
use crate::{Actor, Ended, Error, Limits, Spec, Standing};
use crate::{FAIL_IN, FAILED};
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
    tree_under(shape, top_cap, 8000)
}

/// [`tree`] under a root with CPU cap `root_cap`: `u32::MAX` promotes to
/// the host.
fn tree_under(shape: &[Shape], top_cap: Option<u32>, root_cap: u32) -> (Tree, Vec<u32>) {
    let mut t = Tree::new();
    let limits = |memory, cells| Limits {
        memory,
        cpu_ns: u64::MAX,
        sockets: 0,
        cells,
    };
    let root = Spec {
        limits: limits(1 << 40, 4096),
        cpu_max: root_cap,
        ..Spec::default()
    };
    t.add_root(1, root, 0).unwrap();
    let top = Spec {
        limits: limits(1 << 38, 1024),
        cpu_max: top_cap.unwrap_or(root_cap),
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

/// The end walk of [`run`], its top removed by [`Tree::end_lagging`]
/// (design D2 of `tree-in-parts`), each promoted child counted after the
/// mark and before `deaths` as its parent's walk counts it. Returns the
/// removal's result.
fn run_lagging(t: &mut Tree, deaths: &[prop::sample::Index]) -> Ended {
    let mut f = fresh();
    t.seal(TOP).unwrap();
    t.mark(TOP).unwrap();
    let counts: Vec<(u32, u32)> = t
        .iter()
        .filter(|n| n.on_parent_end() == OnParentEnd::Promote)
        .map(|n| (n.id(), below(t, n.id()).len() as u32))
        .collect();
    assert_eq!(t.end(TOP, 0, &mut f), Ok(Ended::default()));
    let mut walk = Walk::new(t, TOP, Kind::End).unwrap();
    let mut deaths = deaths.iter();
    let mut last = None;
    while let Some(act) = walk.next(t) {
        if let Some(d) = deaths.next() {
            let alive: Vec<u32> = below(t, TOP)
                .into_iter()
                .filter(|&c| !t.get(c).unwrap().is_dead())
                .collect();
            if let Some(&c) = alive.get(d.index(alive.len().max(1))) {
                assert_eq!(t.end(c, 0, &mut f), Ok(Ended::default()), "{c} dies");
                if act == Act::End(c) {
                    continue;
                }
            }
        }
        match act {
            Act::End(c) => assert_eq!(t.end(c, 0, &mut f), Ok(Ended::default())),
            Act::Remove(c) => last = Some(t.end_lagging(c, 0, &mut f, &counts).unwrap()),
            a => panic!("{a:?} in an end walk"),
        }
        t.check().unwrap();
    }
    last.expect("the top removed")
}

/// What `t`'s readers say of every cell is what `today`'s say, but for
/// numbers: those of a promoted subtree's cells not numbered yet, or
/// numbered among today's numbers of that subtree, and every number held
/// found by its holder alone, never by a cell's number of before.
fn reads_as(t: &Tree, today: &Tree, promoted: &[u32]) {
    t.check().unwrap();
    for n in today.iter() {
        let c = n.id();
        let (ours, theirs) = (t.standing(t.get(c).unwrap()), today.standing(n));
        let pid = theirs.pid;
        assert_eq!(Standing { pid, ..ours }, theirs, "{c}");
        let top = promoted
            .iter()
            .find(|&&p| today.is_ancestor(p, c) || p == c);
        match (t.pid(c), top) {
            (Some(x), Some(&p)) => {
                let theirs: Vec<_> = below(today, p).iter().map(|&b| today.pid(b)).collect();
                assert!(
                    theirs.contains(&Some(x)),
                    "{c}'s number {x} not its subtree's"
                );
            }
            (Some(x), None) => assert_eq!(Some(x), today.pid(c), "{c} renumbered"),
            (None, _) => {
                let old = t.get(c).unwrap();
                assert_ne!(
                    t.numbered(old.domain(), old.pid()),
                    Some(c),
                    "{c} by its old number"
                );
            }
        }
        if let Some(x) = t.pid(c) {
            assert_eq!(
                t.numbered(t.domain(c).unwrap(), x),
                Some(c),
                "{c} by its number"
            );
        }
    }
}

proptest! {
    /// Design D2 of `tree-in-parts`, decided by the coordinator: the
    /// removal of an end walk's top leaves each promoted subtree's depths,
    /// domain, numbers and caps to the walk over it, and at every part of
    /// that walk the readers say what one end says at once; once it has
    /// passed, the tree is that end's, its numbers given in the walk's
    /// order instead of one level after another.
    #[test]
    fn a_lagging_promotion_reads_as_one_end(
        s in shape(),
        cap in prop::option::of(1u32..=8000),
        host in any::<bool>(),
    ) {
        let (mut t, _) = tree_under(&s, cap, if host { u32::MAX } else { 8000 });
        let mut today = t.clone();
        let want = today.end(TOP, 0, &mut fresh()).unwrap();
        let got = run_lagging(&mut t, &[]);
        prop_assert_eq!(&got, &want);
        reads_as(&t, &today, &got.promoted);
        for &p in &got.promoted {
            let mut walk = Walk::new(&t, p, Kind::Suspend).unwrap();
            while let Some(Act::Suspend(c)) = walk.next(&t) {
                if c != p && let Some((_, new)) = t.apply_lag(c).unwrap() {
                    prop_assert_eq!(t.pid(c), Some(new));
                }
                reads_as(&t, &today, &got.promoted);
            }
            if below(&t, p).len() > 1 {
                prop_assert_eq!(t.clear(p), Err(Error::Closing));
                t.end_lag(p).unwrap();
            }
            t.clear(p).unwrap();
            reads_as(&t, &today, &got.promoted);
        }
        for &p in &got.promoted {
            let mut ours: Vec<_> = below(&t, p).iter().map(|&c| t.pid(c)).collect();
            let mut theirs: Vec<_> = below(&today, p).iter().map(|&c| today.pid(c)).collect();
            ours.sort_unstable();
            theirs.sort_unstable();
            prop_assert_eq!(ours, theirs, "{}'s numbers", p);
            for c in below(&today, p) {
                t.renumber_as(c, today.pid(c).unwrap());
            }
        }
        prop_assert_eq!(t, today);
    }

    /// Cells that die between their parent's walk's count and its top's
    /// removal, and while the walks over the promoted subtrees go on, keep
    /// their nodes: every node is numbered once, within the numbers
    /// reserved, no two cells of a domain share one, and the tree holds.
    #[test]
    fn a_lagging_promotion_numbers_each_node_once(
        s in shape(),
        deaths in proptest::collection::vec(any::<prop::sample::Index>(), 0..20),
        later in proptest::collection::vec(any::<prop::sample::Index>(), 0..20),
    ) {
        let (mut t, _) = tree_under(&s, None, u32::MAX);
        let got = run_lagging(&mut t, &deaths);
        let mut later = later.iter();
        for &p in &got.promoted {
            let (first, sub) = (t.pid(p).unwrap(), below(&t, p));
            let mut walk = Walk::new(&t, p, Kind::Suspend).unwrap();
            while let Some(Act::Suspend(c) | Act::Settle(c)) = walk.next(&t) {
                if let Some(d) = later.next() {
                    let x = sub[d.index(sub.len())];
                    // The top waits for its walk ("never forgotten").
                    let ends = match x == p && sub.len() > 1 {
                        true => Err(Error::Closing),
                        false => Ok(Ended::default()),
                    };
                    if !t.get(x).unwrap().is_dead() {
                        prop_assert_eq!(t.end(x, 0, &mut fresh()), ends);
                    }
                }
                if c != p {
                    t.apply_lag(c).unwrap();
                }
                t.check().unwrap();
            }
            if sub.len() > 1 {
                t.end_lag(p).unwrap();
            }
            let mut pids: Vec<u32> = sub.iter().map(|&c| t.pid(c).unwrap()).collect();
            pids.sort_unstable();
            prop_assert_eq!(pids, (first..first + sub.len() as u32).collect::<Vec<_>>());
            t.check().unwrap();
        }
    }
}

/// What a promoted top's walk has not applied yet (design D2 of
/// `tree-in-parts`, decided by the coordinator): an inner walk keeps the
/// top's removal waiting, and its promotion out is not counted; the
/// lagging top refuses `end`, `reparent` and `clear`, a dead node below it
/// stays until the walk is done, and a cell is found by no number until
/// the walk numbers it.
#[test]
fn a_lagging_top_waits_for_its_walk() {
    let mut f = fresh();
    let mut t = Tree::new();
    let spec = |memory, cells, policy| Spec {
        limits: Limits {
            memory,
            cpu_ns: u64::MAX,
            sockets: 0,
            cells,
        },
        on_parent_end: policy,
        ..Spec::default()
    };
    let (c, p) = (OnParentEnd::Cascade, OnParentEnd::Promote);
    t.add_root(1, spec(1024 * MIB, 64, c), 0).unwrap();
    // 1 > TOP > 20 (promote) > 21 > 22 (an inner walk's top) > 23
    // (promote) > 24.
    t.add_child(TOP, 1, spec(512 * MIB, 32, c), Actor::Host, &none)
        .unwrap();
    for (id, parent, memory, cells, policy) in [
        (20, TOP, 128, 8, p),
        (21, 20, 16, 1, c),
        (22, 20, 64, 4, c),
        (23, 22, 16, 2, p),
        (24, 23, 8, 0, c),
    ] {
        let s = spec(memory * MIB, cells, policy);
        t.add_child(id, parent, s, Actor::Host, &none).unwrap();
    }
    let (old_domain, old_pid) = (t.domain(21).unwrap(), t.pid(21).unwrap());
    t.seal(22).unwrap();
    t.mark(22).unwrap();
    t.seal(TOP).unwrap();
    t.mark(TOP).unwrap();
    assert_eq!(t.end(TOP, 0, &mut f), Ok(Ended::default()));
    assert_eq!(
        t.end_lagging(TOP, 0, &mut f, &[(20, 5)]),
        Err(Error::Closing),
        "22's walk is open"
    );
    // 22's walk promotes 23 out, to the host: 20's count, taken after,
    // leaves it out.
    assert_eq!(t.end(22, 0, &mut f), Ok(Ended::default()));
    let ended = t.end(22, 0, &mut f).unwrap();
    assert_eq!(ended.promoted, [23]);
    t.clear(23).unwrap();
    assert_eq!(
        t.end_lagging(TOP, 0, &mut f, &[]),
        Err(Error::Invalid),
        "20 not counted"
    );
    let ended = t.end_lagging(TOP, 0, &mut f, &[(20, 2)]).unwrap();
    assert_eq!(ended.promoted, [20]);
    let domain = t.domain(20).unwrap();
    assert_ne!(domain, old_domain);
    let at = |t: &Tree, id| t.standing(t.get(id).unwrap());
    assert_eq!((at(&t, 20).pid, at(&t, 20).depth), (Some(1), 1));
    let n = at(&t, 21);
    assert_eq!((n.domain, n.pid, n.depth), (domain, None, 2));
    assert_eq!(
        t.numbered(old_domain, old_pid),
        None,
        "21 by its old number"
    );
    assert_eq!(t.numbered(domain, 2), None, "21 by its new one, early");
    let none = &none;
    assert_eq!(t.end(20, 0, &mut f), Err(Error::Closing));
    assert_eq!(
        t.reparent(20, 1, Actor::Host, none, 0, &mut f),
        Err(Error::Closing)
    );
    assert_eq!(t.clear(20), Err(Error::Closing));
    assert_eq!(t.end(21, 0, &mut f), Ok(Ended::default()), "21 dies");
    assert_eq!(t.end(21, 0, &mut f), Err(Error::Closing), "before the walk");
    t.check().unwrap();
    assert_eq!(t.end_lag(20), Err(Error::Invalid), "21 still waits");
    for id in [20, 21] {
        assert_eq!(t.rekey(id, 60), None, "{id} not resumed yet");
    }
    assert_eq!(t.apply_lag(21), Ok(Some((old_pid, 2))));
    t.end_lag(20).unwrap();
    assert_eq!(t.numbered(domain, 2), Some(21));
    assert_eq!(t.end(21, 0, &mut f), Ok(Ended::default()), "after it");
    t.clear(20).unwrap();
    let resumed = t.rekey(20, 60).map(|(pid, d)| (pid.get(), d));
    assert_eq!(resumed, Some((3, domain)), "resumed now");
    t.check().unwrap();
}

/// The removal that leaves a promotion lagging, and each cell its walk
/// applies, change nothing without memory, wherever it is missing, and
/// say so; a cell with one below it that still waits is not applied, as
/// what waits there would be taken for applied.
#[test]
fn a_lagging_promotion_without_memory_changes_nothing() {
    fn at_each_allocation<T>(
        t: &mut Tree,
        mut act: impl FnMut(&mut Tree) -> Result<T, Error>,
    ) -> (T, u32) {
        for k in 0.. {
            let before = t.clone();
            FAIL_IN.with(|f| f.set(Some(k)));
            let r = act(t);
            FAIL_IN.with(|f| f.set(None));
            if !FAILED.with(|f| f.replace(false)) {
                return (r.expect("with memory"), k);
            }
            assert_eq!(r.err(), Some(Error::NoMemory), "allocation {k}");
            assert_eq!(*t, before, "allocation {k}");
            t.check().unwrap();
        }
        unreachable!()
    }
    let limits = |memory, cells| Limits {
        memory,
        cpu_ns: u64::MAX,
        sockets: 0,
        cells,
    };
    let spec = |memory, cells, on_parent_end, cpu_max| Spec {
        limits: limits(memory * MIB, cells),
        on_parent_end,
        cpu_max,
        ..Spec::default()
    };
    let (c, p) = (OnParentEnd::Cascade, OnParentEnd::Promote);
    let mut t = Tree::new();
    t.add_root(1, spec(1024, 64, c, 8000), 0).unwrap();
    for (id, parent, s) in [
        (TOP, 1, spec(512, 32, c, 4000)),
        // Each gets half of the cap that ends above them.
        (20, TOP, spec(128, 8, p, 4000)),
        (30, TOP, spec(128, 8, p, 4000)),
        (21, 20, spec(64, 4, c, 4000)),
        (22, 21, spec(32, 0, c, 4000)),
    ] {
        t.add_child(id, parent, s, Actor::Host, &none).unwrap();
    }
    // A kill is never refused, so its bits take no memory (D5).
    FAIL_IN.with(|f| f.set(Some(0)));
    t.seal(TOP).unwrap();
    t.mark(TOP).unwrap();
    FAIL_IN.with(|f| f.set(None));
    t.end(TOP, 0, &mut fresh()).unwrap();
    let counts = [(20, 3), (30, 1)];
    let (ended, failed) =
        at_each_allocation(&mut t, |t| t.end_lagging(TOP, 0, &mut fresh(), &counts));
    assert_eq!((ended.promoted.len(), failed > 0), (2, true));
    assert_eq!(t.apply_lag(21), Err(Error::Invalid), "22 still waits");
    let mut cap = |id| {
        assert_eq!(t.standing(t.get(id).unwrap()).cpu_max, 2000, "{id} waiting");
        let (_, failed) = at_each_allocation(&mut t, |t| t.apply_lag(id));
        assert_eq!(failed, 1, "{id}'s policy");
        assert_eq!(t.get(id).unwrap().cpu_max(), 2000, "{id} applied");
        assert_eq!(t.apply_lag(id), Ok(None), "{id} once");
    };
    cap(22);
    cap(21);
    t.end_lag(20).unwrap();
    assert_eq!(t.end_lag(30), Err(Error::Invalid), "no cell below it");
    t.check().unwrap();
}
