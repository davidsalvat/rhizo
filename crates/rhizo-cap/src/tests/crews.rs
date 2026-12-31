//! Crews: leads and their processes in the tree, and what is refused of a
//! process (designs D1 and D6 of `add-cell-processes`).

use super::{MIB, fresh, limits, none, spec};
use crate::limits::{CHILDREN_MAX, DEPTH_MAX};
use crate::*;
use crate::{FAIL_IN, FAILED};
use proptest::prelude::*;

/// A cell that may have processes.
fn lead(memory: u64, cells: u32) -> Spec {
    Spec {
        procs: true,
        ..spec(limits(memory, cells))
    }
}

/// Lead 1 with egress `full` in domain 1, its processes 2 and 3 (made by
/// 2), and its child 4, no process.
fn crew() -> Tree {
    let mut t = Tree::new();
    let s = Spec {
        egress: Egress::Full,
        ..lead(64 * MIB, 8)
    };
    t.add_root(1, s, 0).unwrap();
    t.add_process(2, 1, &none).unwrap();
    t.add_process(3, 2, &none).unwrap();
    let s = spec(limits(16 * MIB, 1));
    t.add_child(4, 1, s, Actor::Cell(1), &none).unwrap();
    t.check().unwrap();
    t
}

/// Every process is a child of the lead, whoever made it, acts as the lead
/// and takes one descendant of its limits and nothing else.
#[test]
fn processes_are_children_of_the_lead() {
    let t = crew();
    let n = |id| t.get(id).unwrap();
    assert_eq!([1, 2, 3, 4].map(|id| t.party(id)), [1, 1, 1, 4]);
    assert_eq!([2, 3].map(|id| n(id).parent()), [1, 1]);
    assert_eq!([1, 2, 3, 4].map(|id| t.pid(id)), [1, 2, 3, 4].map(Some));
    let crew = [1, 2, 3, 4].map(|id| n(id).mode() == Mode::Crew);
    assert_eq!(crew, [false, true, true, false]);
    assert_eq!(
        [1, 2, 3, 4].map(|id| n(id).procs()),
        [true, true, true, false]
    );
    let own = t.own(1).unwrap();
    assert_eq!((own.memory, own.sockets), (48 * MIB, 48), "child 4's gone");
    assert_eq!(own.cells, 8 - 2 - 2);
    assert!(t.spec(1).unwrap().procs);
}

/// Processes come from a cell that may have them only, which the host says,
/// or a cell that may itself, and only of a cell with limits.
#[test]
fn only_a_cell_with_the_flag_has_processes() {
    let mut t = crew();
    let before = t.clone();
    assert_eq!(t.add_process(9, 4, &none), Err(Error::Denied));
    assert_eq!(t.add_process(9, 7, &none), Err(Error::NotFound));
    assert_eq!(t.add_process(3, 1, &none), Err(Error::Exists));
    let open = Spec {
        procs: true,
        ..Spec::default()
    };
    assert_eq!(t.add_root(9, open, 0), Err(Error::Unlimited));
    let was = t.get(1).unwrap().limits();
    for l in [
        Limits {
            memory: u64::MAX,
            ..was
        },
        Limits {
            sockets: u32::MAX,
            ..was
        },
        Limits {
            cells: u32::MAX,
            ..was
        },
    ] {
        t.end(4, 0, &mut fresh()).unwrap();
        for p in [2, 3] {
            t.end(p, 0, &mut fresh()).unwrap();
        }
        let got = t.set_limits(1, l, Actor::Host, &none);
        assert_eq!(got, Err(Error::Unlimited), "a lead without a child");
        t = before.clone();
    }
    let s = lead(MIB, 0);
    let got = t.add_child(5, 4, s.clone(), Actor::Cell(4), &none);
    assert_eq!(got, Err(Error::Denied), "4 may not itself");
    assert_eq!(t, before);
    t.add_child(5, 4, s.clone(), Actor::Cell(1), &none).unwrap();
    t.add_child(6, 1, s, Actor::Host, &none).unwrap();
    assert!(t.get(5).unwrap().procs() && t.get(6).unwrap().procs());
    // The copy of a lead is a lead, without its processes.
    t.add_copies(1, &[10], &none, &mut |_, _, _| ()).unwrap();
    assert!(t.get(10).unwrap().procs());
    assert_eq!(t.children(10).count(), 0);
    t.add_process(11, 10, &none).unwrap();
    t.check().unwrap();
}

/// The bounds of a crew: its lead's descendants, with those that ended and
/// were not waited for, the children of a cell, and the depth.
#[test]
fn a_crew_stops_at_its_bounds() {
    let mut t = crew();
    let ended = |n| {
        move |_| Limits {
            cells: n,
            ..Limits::ZERO
        }
    };
    t.add_process(5, 3, &ended(3)).unwrap();
    assert_eq!(t.add_process(6, 3, &ended(3)), Err(Error::Budget));
    for id in 6..9 {
        t.add_process(id, 5, &ended(0)).unwrap();
    }
    assert_eq!(t.add_process(9, 5, &ended(0)), Err(Error::Budget));
    t.end(5, 0, &mut fresh()).unwrap();
    t.add_process(9, 8, &ended(0)).unwrap();
    t.check().unwrap();

    let mut t = Tree::new();
    t.add_root(1, lead(MIB, 5000), 0).unwrap();
    for id in 2..2 + u32::from(CHILDREN_MAX) {
        t.add_process(id, id - 1, &none).unwrap();
    }
    let got = t.add_process(5000, 1, &none);
    assert_eq!(got, Err(Error::TooManyChildren));

    let mut t = Tree::new();
    let depth = u32::from(DEPTH_MAX);
    t.add_root(1, lead(MIB, 3 * depth), 0).unwrap();
    for id in 2..=depth {
        let s = lead(MIB, 3 * (depth + 1 - id));
        t.add_child(id, id - 1, s, Actor::Host, &none).unwrap();
    }
    t.add_process(100, depth - 1, &none).unwrap();
    t.add_process(101, 100, &none).unwrap();
    assert_eq!(t.add_process(102, depth, &none), Err(Error::TooDeep));
    t.check().unwrap();
}

/// A crew ends with its lead, its processes last to say otherwise, and is
/// sealed with it.
#[test]
fn a_crew_ends_with_its_lead() {
    let mut t = crew();
    t.set_on_parent_end(4, OnParentEnd::Promote, Actor::Host)
        .unwrap();
    let mut sealed = t.clone();
    sealed.seal(3).unwrap();
    assert_eq!(sealed.add_process(9, 3, &none), Err(Error::Closing));
    sealed.add_process(9, 2, &none).unwrap();
    sealed.seal(1).unwrap();
    assert_eq!(sealed.add_process(10, 2, &none), Err(Error::Closing));

    let ended = t.end(1, 0, &mut fresh()).unwrap();
    assert_eq!((ended.gone, ended.promoted), (vec![3, 2], vec![4]));
    t.check().unwrap();
}

/// What `f` says of process 3 of a [`crew`], which it leaves as it was.
fn of_a_process<T>(f: impl FnOnce(&mut Tree) -> Result<T, Error>) -> Option<Error> {
    let mut t = crew();
    let before = t.clone();
    let got = f(&mut t).err();
    assert_eq!(t, before);
    t.check().unwrap();
    got
}

const REFUSED: Option<Error> = Some(Error::Process);

#[test]
fn a_process_is_not_moved() {
    for to in [HOST, 4] {
        for by in [Actor::Host, Actor::Cell(1)] {
            let got = of_a_process(|t| t.reparent(3, to, by, &none, 0, &mut fresh()));
            assert_eq!(got, REFUSED);
        }
    }
    let ends = |t: &mut Tree| t.set_on_parent_end(3, OnParentEnd::Promote, Actor::Host);
    assert_eq!(of_a_process(ends), REFUSED);
}

#[test]
fn nothing_goes_below_a_process() {
    let under = |t: &mut Tree| t.reparent(4, 3, Actor::Host, &none, 0, &mut fresh());
    assert_eq!(of_a_process(under), REFUSED);
    let zero = || spec(Limits::ZERO);
    let child = |t: &mut Tree| t.add_child(9, 3, zero(), Actor::Host, &none);
    assert_eq!(of_a_process(child), REFUSED);
    let module = |t: &mut Tree| t.add_module(9, 3, zero(), Actor::Host);
    assert_eq!(of_a_process(module), REFUSED);
}

#[test]
fn a_process_is_not_copied() {
    let copy = |t: &mut Tree| t.add_copies(3, &[9], &none, &mut |_, _, _| ());
    assert_eq!(of_a_process(copy), REFUSED);
}

#[test]
fn a_process_gets_no_limits() {
    let set = |t: &mut Tree| t.set_limits(3, limits(MIB, 0), Actor::Host, &none);
    assert_eq!(of_a_process(set), REFUSED);
    let zero = |t: &mut Tree| t.set_limits(3, Limits::ZERO, Actor::Cell(1), &none);
    assert_eq!(of_a_process(zero), REFUSED);
    let set = |t: &mut Tree| t.set_cpus(3, 0b10);
    assert_eq!(of_a_process(set), REFUSED);
}

/// The lead's egress is the crew's, wider or narrower.
#[test]
fn a_process_gets_no_egress() {
    let set = |t: &mut Tree| t.set_egress(3, Egress::None, Egress::None, Actor::Host);
    assert_eq!(of_a_process(set), REFUSED);
    let mut t = crew();
    for e in [Egress::None, Egress::Full] {
        t.set_egress(1, e.clone(), e.clone(), Actor::Host).unwrap();
        assert_eq!(t.get(t.party(3)).unwrap().egress(), &e);
        t.check().unwrap();
    }
}

#[test]
fn a_process_gets_no_budgets() {
    let net = NetBudget { bps: 1, conns: 1 };
    assert_eq!(of_a_process(|t| t.set_net(3, Some(net))), REFUSED);
    let late = Some((1, OnDeadline::Kill));
    let set = |t: &mut Tree| t.set_deadline(3, late, 0, true);
    assert_eq!(of_a_process(set), REFUSED);
    let modules = |t: &mut Tree| t.set_modules(3, modules::Policy::EMPTY, Actor::Host, &none);
    assert_eq!(of_a_process(modules), REFUSED);
}

/// Grants are the lead's: none is made for a process, moved to it or made
/// on it, whoever asks.
#[test]
fn a_process_holds_no_grant() {
    let t = crew();
    let mut g = Grants::new();
    let mut ch = Channels::new();
    let ask = |rights, holder| Ask {
        rights,
        holder,
        ..Ask::default()
    };
    let cell = Object::Cell;
    for by in [Actor::Host, Actor::Cell(1)] {
        let to = g.grant(&t, &ch, by, cell(4), ask(Rights::OBSERVE, 3));
        assert_eq!(to, Err(Error::Process));
        let on = g.grant(&t, &ch, by, cell(3), ask(Rights::OBSERVE, 1));
        assert_eq!(on, Err(Error::Process));
    }
    let id = g
        .grant(&t, &ch, Actor::Host, cell(4), ask(Rights::OBSERVE, 1))
        .unwrap();
    let to = ask(Rights::OBSERVE, 3);
    let got = g.derive(&t, 1, id, to, &|_| AccelBudget::ZERO);
    assert_eq!(got, Err(Error::Process));
    // Nor is a channel its own, which would make it one party of it.
    let made = |ch: &mut Channels, by| ch.create(&t, Actor::Cell(by), &none);
    assert_eq!(made(&mut ch, 3), Err(Error::Process));
    let c = made(&mut ch, 1).unwrap();
    let end = Object::Endpoint(Channels::endpoints(c)[0]);
    let to = g.grant(&t, &ch, Actor::Cell(1), end, ask(Rights::SEND, 3));
    assert_eq!(to, Err(Error::Process));
    g.grant(&t, &ch, Actor::Cell(1), end, ask(Rights::SEND, 1))
        .unwrap();
    assert_eq!(g.held_by(3).count(), 0);
    assert_eq!(g.held_by(t.party(3)).count(), 2);
}

#[derive(Debug, Clone)]
enum Op {
    Fork(u8),
    Child(u8, u8, bool),
    End(u8),
    Move(u8, u8),
    Copy(u8),
    Shrink(u8),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => any::<u8>().prop_map(Op::Fork),
        3 => (any::<u8>(), 1u8..4, any::<bool>()).prop_map(|(p, d, l)| Op::Child(p, d, l)),
        2 => any::<u8>().prop_map(Op::End),
        1 => (any::<u8>(), any::<u8>()).prop_map(|(c, to)| Op::Move(c, to)),
        1 => any::<u8>().prop_map(Op::Copy),
        1 => any::<u8>().prop_map(Op::Shrink),
    ]
}

/// The `k`-th cell of `t`, round and round.
fn pick(t: &Tree, k: u8) -> u32 {
    let cells: Vec<u32> = t.iter().map(Node::id).collect();
    cells[usize::from(k) % cells.len()]
}

proptest! {
    /// Task 4.1 of `add-cell-processes`: under any operations a crew's
    /// nodes are children of its lead that reserve nothing but their place
    /// ([`Tree::check`]); a fork leaves every cell what it may use itself
    /// and give, its lead one descendant less; and without memory it
    /// changes nothing.
    #[test]
    fn crews_hold_under_any_operations(ops in prop::collection::vec(op(), 1..80)) {
        let mut t = Tree::new();
        let mut f = fresh();
        t.add_root(1, lead(256 * MIB, 40), 0).unwrap();
        t.add_child(2, 1, lead(32 * MIB, 8), Actor::Host, &none).unwrap();
        for (next, op) in (3..).zip(&ops) {
            if t.is_empty() {
                break;
            }
            match *op {
                Op::Fork(by) => {
                    let by = pick(&t, by);
                    let to = t.party(by);
                    let before = t.clone();
                    let mut let_through = 0;
                    let got = loop {
                        FAIL_IN.with(|f| f.set(Some(let_through)));
                        let got = t.add_process(next, by, &none);
                        FAIL_IN.with(|f| f.set(None));
                        if !FAILED.with(|f| f.replace(false)) {
                            break got;
                        }
                        prop_assert_eq!(got, Err(Error::NoMemory));
                        prop_assert_eq!(&t, &before);
                        let_through += 1;
                    };
                    let had = before.own(to).unwrap();
                    let may = before.get(to).unwrap().procs();
                    prop_assert_eq!(got.is_ok(), may && had.cells > 0, "{:?}", got);
                    for n in before.iter() {
                        let (id, was) = (n.id(), before.own(n.id()).unwrap());
                        let less = u32::from(got.is_ok() && id == to);
                        let now = Limits { cells: was.cells - less, ..was };
                        prop_assert_eq!(t.own(id), Some(now), "cell {}", id);
                    }
                }
                Op::Child(parent, div, leads) => {
                    let parent = pick(&t, parent);
                    let own = t.own(parent).unwrap();
                    let d = u64::from(div) + 1;
                    let l = limits(own.memory / d, own.cells / d as u32);
                    let s = if leads { lead(l.memory, l.cells) } else { spec(l) };
                    let got = t.add_child(next, parent, s, Actor::Host, &none);
                    if t.party(parent) != parent {
                        prop_assert_eq!(got, Err(Error::Process));
                    }
                }
                Op::End(c) => {
                    let c = pick(&t, c);
                    t.end(c, 0, &mut f).unwrap();
                }
                Op::Move(c, to) => {
                    let (c, to) = (pick(&t, c), if to < 64 { HOST } else { pick(&t, to) });
                    let _ = t.reparent(c, to, Actor::Host, &none, 0, &mut f);
                }
                Op::Copy(c) => {
                    let c = pick(&t, c);
                    let _ = t.add_copies(c, &[next], &none, &mut |_, _, _| ());
                }
                Op::Shrink(c) => {
                    let c = pick(&t, c);
                    let held = t.reserved(c).unwrap();
                    let l = limits(held.memory, held.cells);
                    let _ = t.set_limits(c, l, Actor::Host, &none);
                }
            }
            prop_assert_eq!(t.check(), Ok(()), "after {:?}", op);
        }
    }
}
