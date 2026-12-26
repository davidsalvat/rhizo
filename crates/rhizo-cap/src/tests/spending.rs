//! CPU time is paid for where it is used (change `spend-module-cpu-time`):
//! at a cell's end, module children included, and at a move.

use super::{Op, apply, arb_op, fresh, limits, none, spec, timed};
use crate::modules::{Approver, Budget, Policy};
use crate::*;
use proptest::prelude::*;
use std::collections::BTreeMap;

const MIB: u64 = super::MIB;

/// An operation, or a cell that uses some CPU time.
#[derive(Debug, Clone)]
enum Step {
    Do(Op),
    Use(usize, u64),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let i = || 0usize..64;
    let op = arb_op().prop_filter("no walks", |op| !matches!(op, Op::Seal(..) | Op::Clear(_)));
    prop::collection::vec(
        prop_oneof![
            6 => op.prop_map(Step::Do),
            1 => i().prop_map(|c| Step::Do(Op::End(c))),
            2 => (i(), prop::option::of(i()), prop::option::of(i()))
                .prop_map(|(c, to, by)| Step::Do(Op::Reparent(c, to, by))),
            4 => (i(), prop_oneof![0u64..100, 0u64..20_000]).prop_map(|(c, ns)| Step::Use(c, ns)),
        ],
        1..60,
    )
}

/// What every cell may use itself of CPU time, and has left for modules.
fn free(t: &Tree) -> BTreeMap<u32, (u64, u64)> {
    let of = |id| {
        (
            t.own(id).unwrap().cpu_ns,
            t.modules_left(id).unwrap().cpu_ns,
        )
    };
    t.iter().map(|n| (n.id(), of(n.id()))).collect()
}

/// `a - b` and `a + b`, no limit staying none.
fn less(a: u64, b: u64) -> u64 {
    if a == u64::MAX {
        a
    } else {
        a.saturating_sub(b)
    }
}

fn limit(t: &Tree, id: u32) -> u64 {
    t.get(id).unwrap().limits().cpu_ns
}

/// What the roots of `t` may use in all.
fn all(t: &Tree) -> u64 {
    let roots = t.iter().filter(|n| n.is_root());
    roots.fold(0, |sum, n| sum.saturating_add(n.limits().cpu_ns))
}

/// Ends `c` as the kernel does and checks what it cost.
fn end(t: &mut Tree, c: u32, used: &mut BTreeMap<u32, u64>, next: &mut u32) {
    let (parent, module) = (t.get(c).unwrap().parent(), t.get(c).unwrap().is_module());
    let before = all(t);
    let gone = t.end(c, 0, &mut || {
        *next += 1;
        *next
    });
    let gone = gone.unwrap().gone;
    let took = |c: &u32| used.get(c).copied().unwrap_or(0);
    let spent = took(&c) + gone.iter().map(took).sum::<u64>();
    used.remove(&c);
    used.retain(|c, _| !gone.contains(c));
    let (mut mine, was) = (free(t), t.clone());
    t.spend(parent, module, spent);
    let mut paid = 0;
    if let Some((own, left)) = mine.get_mut(&parent) {
        let from = if module { left } else { own };
        paid = spent.min(*from);
        *from = less(*from, spent);
    }
    assert_eq!(free(t), mine, "nobody else's free budget changes");
    let above = |x: u32| x == parent || was.is_ancestor(x, parent);
    for n in t.iter() {
        let falls = if above(n.id()) { paid } else { 0 };
        assert_eq!(n.limits().cpu_ns, less(limit(&was, n.id()), falls));
    }
    assert!(all(t) <= before, "an end created CPU time");
}

/// The host or a cell moves `c`: refused, nothing changes; made, each cell
/// has exactly the sums of design D7.
fn move_to(
    t: &mut Tree,
    c: u32,
    to: u32,
    by: Actor,
    used: &mut BTreeMap<u32, u64>,
    next: &mut u32,
) {
    let took = |c: u32| used.get(&c).copied().unwrap_or(0);
    let usage = |c: u32| Limits {
        cpu_ns: took(c),
        ..Limits::ZERO
    };
    let (was, mut want) = (t.clone(), free(t));
    let moved = t.reparent(c, to, by, &usage, 0, &mut || {
        *next += 1;
        *next
    });
    let node = was.get(c).unwrap();
    let old = node.parent();
    if moved.is_err() || old == to {
        assert_eq!(*t, was, "nothing moved");
        return;
    }
    let sub = was.subtree(c).unwrap();
    let past: Vec<(u32, u64)> = sub
        .iter()
        .map(|&c| (c, took(c).saturating_sub(want[&c].0)))
        .collect();
    for &c in &sub {
        let own = &mut want.get_mut(&c).unwrap().0;
        *own = less(*own, took(c));
    }
    for (c, past) in past {
        let n = was.get(c).unwrap();
        if let Some((own, left)) = want.get_mut(&n.parent()) {
            let from = if n.is_module() { left } else { own };
            *from = less(*from, past);
        }
    }
    // Then the move itself: the reservation, what is left of it, changes
    // places, or leaves the cells above for good at a cell's request.
    let charge = limit(t, c);
    if let Some((own, left)) = want.get_mut(&old)
        && (to != HOST || by == Actor::Host)
    {
        let from = if node.is_module() { left } else { own };
        *from = from.saturating_add(charge);
    }
    if let Some((own, _)) = want.get_mut(&to) {
        *own = less(*own, charge);
    }
    assert_eq!(free(t), want, "moving {c} from {old} to {to}");
    let bounded = |t: &Tree, c| limit(t, c) != u64::MAX;
    assert!(sub.iter().all(|&c| bounded(t, c) == bounded(&was, c)));
    used.retain(|c, _| !sub.contains(c));
}

fn run(steps: &[Step]) {
    let mut t = Tree::new();
    t.add_root(1, spec(timed(64 * MIB, 100_000, 32)), 0)
        .unwrap();
    let (mut next, mut used) = (1, BTreeMap::new());
    for step in steps {
        let ids: Vec<u32> = t.iter().map(|n| n.id()).collect();
        if ids.is_empty() {
            return;
        }
        let pick = |i: usize| ids[i % ids.len()];
        match step {
            Step::Use(c, ns) => *used.entry(pick(*c)).or_default() += ns,
            Step::Do(Op::End(c)) => end(&mut t, pick(*c), &mut used, &mut next),
            Step::Do(Op::Reparent(c, to, by)) => {
                let by = by.map_or(Actor::Host, |i| Actor::Cell(pick(i)));
                move_to(
                    &mut t,
                    pick(*c),
                    to.map_or(HOST, pick),
                    by,
                    &mut used,
                    &mut next,
                );
            }
            Step::Do(op) => {
                let was = t.clone();
                match apply(&mut t, op, &mut next) {
                    Err(_) => assert_eq!(t, was, "{op:?} failed but changed the tree"),
                    // A cell that is resumed keeps its count.
                    Ok(()) if let Op::Rekey(c) = op => {
                        if let Some(ns) = used.remove(&pick(*c)) {
                            used.insert(t.iter().last().unwrap().id(), ns);
                        }
                    }
                    Ok(()) => {
                        for n in t.iter().filter(|n| was.get(n.id()).is_none()) {
                            let p = t.get(n.parent());
                            let bound = p.is_some_and(|p| p.modules().budget().cpu_ns != u64::MAX);
                            let ran = matches!(op, Op::Module(..)) && n.limits().cpu_ns == 0;
                            assert!(!(ran && bound), "a module without CPU time");
                        }
                    }
                }
            }
        }
        assert_eq!(t.check(), Ok(()), "after {step:?}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, ..ProptestConfig::default() })]

    /// Spec `cell-modules`, "Module CPU time is spent", and
    /// `cell-hierarchy`, "CPU time is paid where it is used": whatever is
    /// made, used, moved and ended, each cell keeps exactly what the time
    /// used under it leaves (see [`end`] and [`move_to`]), and every parent
    /// of a module child can pay for it.
    #[test]
    fn time_is_paid_where_it_is_used(steps in steps()) {
        run(&steps);
    }
}

/// Root 1 with 2,000 ns, 1,000 of them for modules.
fn agent() -> Tree {
    let mut t = Tree::new();
    t.add_root(1, spec(timed(64 * MIB, 2000, 16)), 0).unwrap();
    let budget = Budget {
        children: 4,
        memory: 8 * MIB,
        cpu_ns: 1000,
        sockets: 8,
    };
    let policy = Policy::new(budget, Approver::Host, &[]).unwrap();
    t.set_modules(1, policy, Actor::Host, &none).unwrap();
    t
}

/// Adds module 2 of `limit` ns to cell 1 and ends it once it used `ns`.
fn module(t: &mut Tree, limit: u64, ns: u64) -> Result<(), Error> {
    t.add_module(2, 1, spec(timed(MIB, limit, 0)), Actor::Cell(1))?;
    t.end(2, 0, &mut fresh())?;
    t.spend(1, true, ns);
    assert_eq!(t.check(), Ok(()));
    Ok(())
}

/// Spec `cell-modules`, "A module added over and over", "Always one slice
/// too many" and "A module with no CPU time".
#[test]
fn modules_spend_their_time() {
    let mut t = agent();
    for left in [700, 400, 100] {
        module(&mut t, 400, 300).unwrap();
        assert_eq!(t.modules_left(1).unwrap().cpu_ns, left);
        assert_eq!(
            (limit(&t, 1), t.own(1).unwrap().cpu_ns),
            (1000 + left, 1000)
        );
    }
    assert_eq!(module(&mut t, 400, 0), Err(Error::Budget));
    assert_eq!(module(&mut t, 0, 0), Err(Error::Budget), "for nothing");
    // Time past the limit costs what is left, and nothing of the agent's.
    module(&mut t, 1, 60).unwrap();
    module(&mut t, 1, 60).unwrap();
    assert_eq!(t.modules_left(1).unwrap().cpu_ns, 0);
    assert_eq!((limit(&t, 1), t.own(1).unwrap().cpu_ns), (1000, 1000));
    assert_eq!(module(&mut t, 1, 0), Err(Error::Budget));
}

/// Spec `cell-modules`, "What is left of the budget travels": to copies, and
/// to a cell made again from the spec of the first. A new policy starts anew.
#[test]
fn copies_get_what_is_left() {
    let mut t = agent();
    module(&mut t, 400, 300).unwrap();
    t.add_copies(1, &[5, 6], &none, &mut |_, _, _| {}).unwrap();
    let spec = t.spec(1).unwrap();
    t.add_root(7, spec, 0).unwrap();
    for id in [1, 5, 6, 7] {
        assert_eq!(limit(&t, id), 1700);
        assert_eq!(t.modules_left(id).unwrap().cpu_ns, 700, "cell {id}");
        assert_eq!(t.module_budget(id).unwrap().cpu_ns, 700);
    }
    let policy = |id| t.get(id).unwrap().policy();
    assert!(
        alloc::sync::Arc::ptr_eq(policy(5), policy(6)),
        "one for all"
    );
    let whole = t.get(1).unwrap().modules().clone();
    t.set_modules(1, whole, Actor::Host, &none).unwrap();
    assert_eq!(t.modules_left(1).unwrap().cpu_ns, 1000);
    assert_eq!(t.check(), Ok(()));
}

/// Spec `cell-hierarchy`, "Nothing left" and "Past the limit": a cell of
/// 100 ns that used 110 leaves a parent that may use 50 with 40, one that
/// may use 4 with nothing, and none of them unlimited; a refused move
/// changes nothing.
#[test]
fn a_move_pays_for_the_time_used() {
    for (own, left) in [(50, 40), (4, 0)] {
        let mut t = Tree::new();
        t.add_root(1, spec(limits(64 * MIB, 16)), 0).unwrap();
        t.add_child(2, 1, spec(timed(8 * MIB, 100 + own, 4)), Actor::Host, &none)
            .unwrap();
        t.add_child(3, 2, spec(timed(MIB, 100, 0)), Actor::Host, &none)
            .unwrap();
        t.add_child(4, 1, spec(timed(8 * MIB, 500, 4)), Actor::Host, &none)
            .unwrap();
        t.add_child(5, 1, spec(timed(MIB / 2, 500, 4)), Actor::Host, &none)
            .unwrap();
        let used = |c| Limits {
            cpu_ns: if c == 3 { 110 } else { 0 },
            ..Limits::ZERO
        };
        let was = t.clone();
        let moved = |t: &mut Tree, to| t.reparent(3, to, Actor::Host, &used, 0, &mut fresh());
        assert_eq!(
            moved(&mut t, 5),
            Err(Error::Budget),
            "no memory for it there"
        );
        assert_eq!(t, was);
        moved(&mut t, 4).unwrap();
        assert_eq!(limit(&t, 3), 0);
        assert_eq!((limit(&t, 2), t.own(2).unwrap().cpu_ns), (left, left));
        assert_eq!((limit(&t, 4), t.own(4).unwrap().cpu_ns), (500, 500));
        assert_eq!(t.check(), Ok(()));
    }
}

/// A move is checked with the limits as they will be: a cell of 2,000 ns
/// used 50, its module of 100 used 150 and its child of 100 used 130, so a
/// parent with 1,670 can take it and one with less cannot.
#[test]
fn a_move_fits_by_what_is_left() {
    let mut t = agent();
    let used = |c| Limits {
        cpu_ns: [0, 50, 150, 130].get(c as usize).copied().unwrap_or(0),
        ..Limits::ZERO
    };
    t.add_module(2, 1, spec(timed(MIB, 100, 0)), Actor::Cell(1))
        .unwrap();
    t.add_child(3, 1, spec(timed(MIB, 100, 0)), Actor::Host, &none)
        .unwrap();
    let modules = t.get(1).unwrap().modules().clone();
    for (id, ns) in [(8, 1669), (9, 1670)] {
        t.add_root(id, spec(timed(256 * MIB, 9000, 64)), 0).unwrap();
        t.set_modules(id, modules.clone(), Actor::Host, &none)
            .unwrap();
        // Its module budget is set aside first.
        let l = timed(256 * MIB, 1000 + ns, 64);
        t.set_limits(id, l, Actor::Host, &none).unwrap();
    }
    let moved = |t: &mut Tree, to| t.reparent(1, to, Actor::Host, &used, 0, &mut fresh());
    assert_eq!(moved(&mut t, 8), Err(Error::Budget));
    moved(&mut t, 9).unwrap();
    assert_eq!((limit(&t, 1), t.own(9).unwrap().cpu_ns), (1670, 0));
    assert_eq!(t.check(), Ok(()));
}
