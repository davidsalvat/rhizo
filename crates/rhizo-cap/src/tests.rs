use crate::limits::{DEPTH_MAX, RULES_MAX};
use crate::*;
use proptest::prelude::*;

const MIB: u64 = 1 << 20;

fn limits(memory: u64, cells: u32) -> Limits {
    Limits {
        memory,
        cpu_ns: u64::MAX,
        sockets: (memory / MIB) as u32, // one per MiB
        cells,
    }
}

fn timed(memory: u64, cpu_ns: u64, cells: u32) -> Limits {
    Limits {
        cpu_ns,
        ..limits(memory, cells)
    }
}

fn spec(l: Limits) -> Spec {
    Spec {
        limits: l,
        ..Spec::default()
    }
}

fn none(_: u32) -> Limits {
    Limits::ZERO
}

/// Cell `by` asks for an identifier, `left` being left, and takes it.
fn ask(t: &mut Tree, by: u32, left: u32) -> Result<(), Error> {
    let family = t.may_ask(by, left)?;
    t.took(family, 1);
    Ok(())
}

/// A source of fresh domain identifiers from 1000 up.
fn fresh() -> impl FnMut() -> u32 {
    let mut next = 1000;
    move || {
        next += 1;
        next
    }
}

fn rule(proto: Proto, addr: [u8; 4], prefix: u8, lo: u16, hi: u16) -> Rule {
    Rule::new(proto, addr, prefix, lo, hi).unwrap()
}

#[test]
fn roots_start_domains_numbered_from_one() {
    let mut t = Tree::new();
    t.add_root(5, spec(limits(64 * MIB, 8)), 0).unwrap();
    t.add_root(9, Spec::default(), 0).unwrap();
    t.add_child(12, 5, spec(limits(16 * MIB, 0)), Actor::Host, &none)
        .unwrap();
    t.add_child(13, 5, spec(limits(16 * MIB, 0)), Actor::Host, &none)
        .unwrap();
    let n = |id| t.get(id).unwrap();
    assert_eq!(
        (n(5).pid(), n(9).pid(), n(12).pid(), n(13).pid()),
        (1, 1, 2, 3)
    );
    assert_eq!((n(12).domain(), n(9).domain()), (5, 9));
    assert_eq!(t.root_of(13), Some(5));
    assert_eq!(t.own(5).unwrap().memory, 32 * MIB);
    assert_eq!(t.own(5).unwrap().cells, 6);
    assert_eq!(t.children(5).collect::<Vec<_>>(), [13, 12]);
    assert_eq!(t.children(HOST).collect::<Vec<_>>(), [5, 9]);
    assert_eq!(n(12).egress(), &Egress::None, "egress none by default");
    t.check().unwrap();
}

/// A cell without a memory limit, or a copy of one, cannot multiply (design
/// D2 of `finite-default-limits` counts on it): it gets no child, no module
/// and no cell moved under it, whoever asks, and what a cell with a limit
/// promotes keeps its limit.
#[test]
fn a_cell_without_a_memory_limit_gets_no_child_by_any_way() {
    let mut t = Tree::new();
    let mut f = fresh();
    t.add_root(1, Spec::default(), 0).unwrap();
    t.add_copies(1, &[2], &none, &mut |_, _, _| ()).unwrap();
    t.add_root(3, spec(limits(8 * MIB, 2)), 0).unwrap();
    t.add_child(4, 3, spec(limits(MIB, 0)), Actor::Cell(3), &none)
        .unwrap();
    for open in [1, 2] {
        let child = || spec(limits(MIB, 0));
        for by in [Actor::Cell(open), Actor::Host] {
            let got = t.add_child(9, open, child(), by, &none);
            assert_eq!(got, Err(Error::Unlimited));
            let got = t.add_module(9, open, child(), by);
            assert_eq!(got, Err(Error::Unlimited));
        }
        let got = t.reparent(3, open, Actor::Host, &none, 0, &mut f);
        assert_eq!(got, Err(Error::Unlimited));
        assert_eq!(t.children(open).count(), 0);
    }
    t.reparent(4, HOST, Actor::Cell(3), &none, 0, &mut f)
        .unwrap();
    assert_eq!(t.get(4).unwrap().limits().memory, MIB, "promoted");
    t.check().unwrap();
}

#[test]
fn children_need_a_bounded_parent_and_room() {
    let mut t = Tree::new();
    t.add_root(1, Spec::default(), 0).unwrap();
    let child = spec(limits(MIB, 0));
    assert_eq!(
        t.add_child(2, 1, child.clone(), Actor::Host, &none),
        Err(Error::Unlimited)
    );
    t.set_limits(1, limits(4 * MIB, 2), Actor::Host, &none)
        .unwrap();
    // The parent uses 3 MiB itself: one more MiB is free.
    let uses = |id: u32| Limits {
        memory: if id == 1 { 3 * MIB } else { 0 },
        ..Limits::ZERO
    };
    let two = spec(limits(2 * MIB, 0));
    assert_eq!(
        t.add_child(2, 1, two, Actor::Host, &uses),
        Err(Error::Budget)
    );
    t.add_child(2, 1, child.clone(), Actor::Host, &uses)
        .unwrap();
    t.add_child(3, 1, child.clone(), Actor::Host, &none)
        .unwrap();
    assert_eq!(
        t.add_child(4, 1, child, Actor::Host, &none),
        Err(Error::Budget),
        "two descendants"
    );
    t.check().unwrap();
}

/// Spec `cell-hierarchy`, "Fork bomb": a cell with a limit of 8
/// descendants never has more in its subtree, however its children try.
#[test]
fn fork_bomb_stops_at_the_descendant_limit() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(64 * MIB, 8)), 0).unwrap();
    let mut next = 2;
    let mut made = 0;
    for _ in 0..100 {
        let parents: Vec<u32> = t.iter().map(|n| n.id()).collect();
        for p in parents {
            let own = t.own(p).unwrap();
            let want = Limits {
                cells: own.cells.saturating_sub(1),
                memory: own.memory / 2,
                ..own
            };
            if t.add_child(next, p, spec(want), Actor::Cell(p), &none)
                .is_ok()
            {
                made += 1;
            }
            next += 1;
        }
    }
    assert_eq!(made, 8);
    assert_eq!(t.subtree(1).unwrap().len(), 9);
    t.check().unwrap();
}

#[test]
fn depth_is_bounded() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(64 * MIB, 100)), 0).unwrap();
    let mut parent = 1;
    for id in 2..=u32::from(DEPTH_MAX) {
        let own = t.own(parent).unwrap();
        let l = limits(own.memory, own.cells - 1);
        t.add_child(id, parent, spec(l), Actor::Cell(parent), &none)
            .unwrap();
        parent = id;
    }
    assert_eq!(t.get(parent).unwrap().depth(), DEPTH_MAX);
    let r = t.add_child(99, parent, spec(limits(0, 0)), Actor::Cell(parent), &none);
    assert_eq!(r, Err(Error::TooDeep));
    t.check().unwrap();
}

/// Spec `cell-hierarchy`, "A child turns on its parent" and "Moves that
/// are refused".
#[test]
fn authority_flows_down() {
    let mut t = Tree::new();
    let mut f = fresh();
    t.add_root(1, spec(limits(64 * MIB, 8)), 0).unwrap();
    t.add_child(2, 1, spec(limits(8 * MIB, 2)), Actor::Host, &none)
        .unwrap();
    t.add_child(3, 1, spec(limits(8 * MIB, 0)), Actor::Host, &none)
        .unwrap();
    t.add_child(4, 2, spec(limits(MIB, 0)), Actor::Host, &none)
        .unwrap();
    t.add_root(10, spec(limits(64 * MIB, 8)), 0).unwrap();
    let before = t.clone();
    assert!(t.controls(Actor::Cell(1), 4) && t.controls(Actor::Cell(2), 4));
    assert!(!t.controls(Actor::Cell(2), 2) && !t.controls(Actor::Cell(2), 1));
    assert!(!t.controls(Actor::Cell(2), 3), "a sibling");
    let r =
        |t: &mut Tree, id, to, by, f: &mut dyn FnMut() -> u32| t.reparent(id, to, by, &none, 0, f);
    assert_eq!(
        r(&mut t, 2, HOST, Actor::Cell(2), &mut f),
        Err(Error::Denied),
        "itself"
    );
    assert_eq!(
        r(&mut t, 1, HOST, Actor::Cell(2), &mut f),
        Err(Error::Denied),
        "its parent"
    );
    assert_eq!(
        r(&mut t, 3, 2, Actor::Cell(2), &mut f),
        Err(Error::Denied),
        "a sibling"
    );
    assert_eq!(
        r(&mut t, 2, 4, Actor::Host, &mut f),
        Err(Error::Cycle),
        "under its child"
    );
    assert_eq!(
        r(&mut t, 2, 10, Actor::Cell(1), &mut f),
        Err(Error::Denied),
        "another domain"
    );
    assert_eq!(
        t.set_limits(2, limits(MIB, 0), Actor::Cell(2), &none),
        Err(Error::Denied)
    );
    assert_eq!(
        t.set_egress(1, Egress::Full, Egress::Full, Actor::Cell(2)),
        Err(Error::Denied)
    );
    assert_eq!(t, before);
    // The parent moves its grandchild under its other child.
    r(&mut t, 4, 3, Actor::Cell(1), &mut f).unwrap_err(); // 3 has no descendants left
    t.set_limits(3, limits(8 * MIB, 1), Actor::Cell(1), &none)
        .unwrap();
    r(&mut t, 4, 3, Actor::Cell(1), &mut f).unwrap();
    assert_eq!(t.get(4).unwrap().parent(), 3);
    assert_eq!(t.reserved(2), Some(Limits::ZERO));
    t.check().unwrap();
}

/// Spec `cell-hierarchy`, "Parent promotes a child".
#[test]
fn promotion_moves_the_reservation() {
    let mut t = Tree::new();
    let mut f = fresh();
    t.add_root(1, spec(limits(64 * MIB, 4)), 0).unwrap();
    t.add_child(2, 1, spec(limits(16 * MIB, 1)), Actor::Host, &none)
        .unwrap();
    t.add_child(3, 2, spec(limits(4 * MIB, 0)), Actor::Host, &none)
        .unwrap();
    t.reparent(2, HOST, Actor::Cell(1), &none, 0, &mut f)
        .unwrap();
    let (p, c) = (t.get(1).unwrap(), t.get(2).unwrap());
    assert_eq!(p.limits().memory, 48 * MIB);
    assert_eq!(p.limits().cells, 2);
    assert_eq!(t.reserved(1), Some(Limits::ZERO));
    assert!(c.is_root());
    assert_eq!(
        (c.limits().memory, c.domain(), c.pid()),
        (16 * MIB, 1001, 1)
    );
    let g = t.get(3).unwrap();
    assert_eq!((g.domain(), g.pid(), g.depth()), (1001, 2, 2));
    t.check().unwrap();
}

/// Roots without a memory limit take the room the kernel's table has left
/// beside the reservations, copies all or none; reserved roots and the
/// cells under them are not counted, and a root changes sides with its
/// memory limit.
#[test]
fn roots_without_a_reservation_fit_the_room() {
    let mut t = Tree::new();
    t.set_room(3);
    t.add_root(1, spec(limits(64 * MIB, 4)), 0).unwrap();
    t.add_child(2, 1, spec(limits(16 * MIB, 1)), Actor::Host, &none)
        .unwrap();
    t.add_root(3, Spec::default(), 0).unwrap();
    assert_eq!(t.unreserved(), 1, "the reserved root and its child apart");
    let refused = t.add_copies(3, &[4, 5, 6], &none, &mut |_, _, _| {});
    assert_eq!(refused, Err(Error::NoMemory));
    assert_eq!((t.len(), t.unreserved()), (3, 1), "none of them");
    t.add_copies(3, &[4, 5], &none, &mut |_, _, _| {}).unwrap();
    assert_eq!(t.add_root(7, Spec::default(), 0), Err(Error::NoMemory));
    t.add_copies(1, &[8], &none, &mut |_, _, _| {}).unwrap();
    t.add_copies(2, &[9], &none, &mut |_, _, _| {}).unwrap();
    t.set_limits(5, limits(8 * MIB, 0), Actor::Host, &none)
        .unwrap();
    assert_eq!(t.unreserved(), 2, "reserved now");
    t.add_root(7, Spec::default(), 0).unwrap();
    t.end(4, 0, &mut fresh()).unwrap();
    t.set_limits(5, Limits::UNLIMITED, Actor::Host, &none)
        .unwrap();
    assert_eq!(t.unreserved(), 3);
    t.check().unwrap();
}

/// Design D4, roots and admission: only roots with a memory limit count,
/// with their socket limits and descendant charges; promotion by a parent
/// moves a reservation, the host's adds one.
#[test]
fn reserved_roots_add_up() {
    let mut t = Tree::new();
    assert_eq!(t.reserved_roots(), Limits::ZERO);
    t.add_root(1, spec(limits(64 * MIB, 4)), 0).unwrap();
    t.add_root(2, spec(Limits::UNLIMITED), 0).unwrap();
    let wide = Limits {
        sockets: u32::MAX,
        cells: u32::MAX,
        ..limits(8 * MIB, 0)
    };
    t.add_root(3, spec(wide), 0).unwrap();
    let both = Limits {
        memory: 72 * MIB,
        cpu_ns: 0,
        sockets: 64,
        cells: 6,
    };
    assert_eq!(t.reserved_roots(), both);
    t.add_child(4, 1, spec(limits(16 * MIB, 1)), Actor::Host, &none)
        .unwrap();
    assert_eq!(t.reserved_roots(), both, "children are carved, not added");
    t.reparent(4, HOST, Actor::Cell(1), &none, 0, &mut fresh())
        .unwrap();
    assert_eq!(t.reserved_roots(), both, "a parent's promotion moves it");
    t.end(4, 0, &mut fresh()).unwrap();
    t.end(1, 0, &mut fresh()).unwrap();
    assert_eq!(
        t.reserved_roots(),
        Limits {
            memory: 8 * MIB,
            cpu_ns: 0,
            sockets: 0,
            cells: 1,
        }
    );
}

#[test]
fn the_host_promotes_without_shrinking() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(64 * MIB, 4)), 0).unwrap();
    t.add_child(2, 1, spec(limits(16 * MIB, 0)), Actor::Host, &none)
        .unwrap();
    t.reparent(2, HOST, Actor::Host, &none, 0, &mut fresh())
        .unwrap();
    assert_eq!(t.get(1).unwrap().limits().memory, 64 * MIB);
    assert_eq!(t.own(1).unwrap().memory, 64 * MIB);
    t.check().unwrap();
}

/// Spec `cell-hierarchy`, "Cascade" and "Promote".
#[test]
fn ending_cascades_or_promotes() {
    let mut t = Tree::new();
    let child = |t: &mut Tree, id, parent, l| t.add_child(id, parent, spec(l), Actor::Host, &none);
    t.add_root(1, spec(timed(64 * MIB, 1_000_000, 8)), 0)
        .unwrap();
    child(&mut t, 2, 1, timed(32 * MIB, 100_000, 6)).unwrap();
    child(&mut t, 3, 2, timed(4 * MIB, 10_000, 1)).unwrap();
    child(&mut t, 4, 3, timed(MIB, 1000, 0)).unwrap();
    let keep = Spec {
        on_parent_end: OnParentEnd::Promote,
        ..spec(timed(8 * MIB, 10_000, 1))
    };
    t.add_child(5, 2, keep, Actor::Host, &none).unwrap();
    child(&mut t, 6, 5, timed(MIB, 1000, 0)).unwrap();
    let ended = t.end(2, 0, &mut fresh()).unwrap();
    assert_eq!(ended.gone, [4, 3]);
    assert_eq!(ended.promoted, [5]);
    let root = t.get(1).unwrap();
    assert_eq!(
        root.limits().memory,
        56 * MIB,
        "the promoted reservation left"
    );
    assert_eq!(root.limits().cells, 6);
    assert_eq!(root.limits().cpu_ns, 1_000_000 - 10_000);
    assert_eq!(t.reserved(1), Some(Limits::ZERO));
    let p = t.get(5).unwrap();
    assert!(p.is_root() && p.pid() == 1 && t.get(6).unwrap().pid() == 2);
    assert_eq!(t.len(), 3);
    t.check().unwrap();
    assert_eq!(t.end(2, 0, &mut fresh()), Err(Error::NotFound));
}

#[test]
fn cells_that_left_leave_no_trace() {
    let mut t = Tree::new();
    for id in 1..=100 {
        t.add_root(id, spec(limits(MIB, 0)), 0).unwrap();
    }
    // Ends and resumes among many cells, as the kernel's.
    for id in (1..=80).step_by(2) {
        t.end(id, 0, &mut fresh()).unwrap();
        assert!(t.rekey(id + 1, 1000 + id).is_some());
        t.check().unwrap();
    }
    assert_eq!(t.len(), 60);
    assert_eq!(t.iter().count(), 60);
    assert_eq!(t.children(HOST).count(), 60);
    assert!(t.get(79).is_none() && t.get(80).is_none() && t.get(1079).is_some());
    assert_eq!(t.end(79, 0, &mut fresh()), Err(Error::NotFound));
    // Identifiers that just left may come back, as any new cell.
    let (mut a, mut b, mut c) = (t.clone(), t.clone(), t);
    assert_eq!(a.add_root(79, spec(limits(MIB, 0)), 0), Ok(1));
    b.add_copies(81, &[77], &none, &mut |_, _, _| {}).unwrap();
    assert!(c.rekey(82, 75).is_some() && c.get(82).is_none());
    for (t, len) in [(&a, 61), (&b, 61), (&c, 60)] {
        assert_eq!(t.len(), len);
        t.check().unwrap();
        let mut u = Tree::new();
        for n in t.iter() {
            u.add_root(n.id(), spec(limits(MIB, 0)), 0).unwrap();
        }
        assert!(t.iter().map(Node::id).eq(u.iter().map(Node::id)));
    }
}

#[test]
fn copies_are_siblings_with_new_numbers() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(64 * MIB, 8)), 0).unwrap();
    t.add_child(2, 1, spec(limits(16 * MIB, 0)), Actor::Host, &none)
        .unwrap();
    assert_eq!(
        t.add_copies(2, &[3, 4, 5, 6], &none, &mut |_, _, _| {}),
        Err(Error::Budget)
    );
    t.add_copies(2, &[3, 4, 5], &none, &mut |_, _, _| {})
        .unwrap();
    assert!((3..=5).all(|c| t.get(c).unwrap().parent() == 1));
    assert_eq!(t.get(5).unwrap().pid(), 5);
    assert_eq!(t.own(1).unwrap().memory, 0);
    // Copies of a root are roots in its domain (the same tenant),
    // numbered after every cell it has, so never with the root's number.
    let mut seen = Vec::new();
    t.add_copies(1, &[7, 8], &none, &mut |k, pid, domain| {
        seen.push((k, pid, domain))
    })
    .unwrap();
    let (a, b) = (t.get(7).unwrap(), t.get(8).unwrap());
    assert!(a.is_root() && b.is_root() && a.domain() == 1 && b.domain() == 1);
    assert_eq!((a.pid(), b.pid(), a.children()), (6, 7, 0));
    assert_eq!(seen, [(0, 6, 1), (1, 7, 1)]);
    assert_eq!(
        t.add_copies(1, &[9, 9], &none, &mut |_, _, _| {}),
        Err(Error::Exists)
    );
    t.check().unwrap();
    // The domain outlives the root it began with: numbers go on.
    let mut fresh = 100;
    t.end(1, 0, &mut || {
        fresh += 1;
        fresh
    })
    .unwrap();
    t.add_copies(7, &[10], &none, &mut |_, _, _| {}).unwrap();
    assert_eq!(t.get(10).map(|n| (n.domain(), n.pid())), Some((1, 8)));
    t.check().unwrap();
    // Promotion still starts a domain of its own.
    t.add_child(11, 7, spec(limits(MIB, 0)), Actor::Host, &none)
        .unwrap();
    assert_eq!(t.get(11).map(|n| (n.domain(), n.pid())), Some((1, 9)));
    t.reparent(11, HOST, Actor::Host, &none, 0, &mut || 200)
        .unwrap();
    assert_eq!(t.get(11).map(|n| (n.domain(), n.pid())), Some((200, 1)));
    t.check().unwrap();
    for id in [7, 8, 10, 11] {
        t.end(id, 0, &mut || 0).unwrap();
    }
    assert!(t.is_empty());
    t.check().unwrap();
}

#[test]
fn rekey_keeps_the_place() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(64 * MIB, 8)), 0).unwrap();
    t.add_child(2, 1, spec(limits(16 * MIB, 2)), Actor::Host, &none)
        .unwrap();
    t.add_child(3, 1, spec(limits(16 * MIB, 0)), Actor::Host, &none)
        .unwrap();
    t.add_child(4, 2, spec(limits(MIB, 0)), Actor::Host, &none)
        .unwrap();
    assert!(t.rekey(2, 40).is_some());
    assert!(t.rekey(2, 41).is_none() && t.rekey(3, 1).is_none());
    let n = t.get(40).unwrap();
    assert_eq!((n.parent(), n.pid(), n.domain()), (1, 5, 1), "a new number");
    assert_eq!(t.get(4).unwrap().parent(), 40);
    assert_eq!(t.rekey(1, 50).map(|n| n.0.get()), Some(6));
    assert_eq!(t.get(40).unwrap().parent(), 50);
    assert_eq!(t.domain(4), Some(1), "the domain keeps its identifier");
    t.check().unwrap();
}

/// A domain gives `i32::MAX` as its last number, and then refuses every
/// way to another cell, or to another number, with nothing changed.
#[test]
fn a_domain_s_numbers_stay_positive() {
    const LAST: u32 = i32::MAX as u32;
    let roomy = || spec(limits(64 * MIB, 8));
    let small = || spec(limits(MIB, 0));
    let mut t = Tree::new();
    t.add_root(1, roomy(), 0).unwrap();
    t.add_child(2, 1, small(), Actor::Host, &none).unwrap();
    // A subtree of two in a domain of its own.
    t.add_root(10, spec(limits(8 * MIB, 1)), 0).unwrap();
    t.add_child(11, 10, small(), Actor::Host, &none).unwrap();
    let near = |left: u32| {
        let mut t = t.clone();
        t.set_next_number(1, LAST + 1 - left);
        t
    };
    let refused = Err(Error::NoNumber);

    let mut a = near(1);
    a.add_child(3, 1, small(), Actor::Host, &none).unwrap();
    assert_eq!(a.get(3).unwrap().pid(), LAST);
    a.check().unwrap();
    let before = a.clone();
    let child = a.add_child(4, 1, small(), Actor::Host, &none);
    assert_eq!(child, refused);
    let mut placed = |_, _, _| panic!("no copy is placed");
    for source in [1, 2] {
        assert_eq!(a.add_copies(source, &[4], &none, &mut placed), refused);
    }
    let moved = a.reparent(10, 1, Actor::Host, &none, 0, &mut fresh());
    assert_eq!(moved, refused);
    assert!(a.iter().eq(before.iter()) && a.len() == before.len());
    a.check().unwrap();

    // What takes no number there goes on: another domain, a move within
    // this one or out of it; and a resumed cell, or one put back where it
    // was, keeps the number it had, which is nobody else's.
    a.add_root(20, small(), 0).unwrap();
    a.reparent(3, HOST, Actor::Host, &none, 0, &mut fresh())
        .unwrap();
    assert_eq!(a.get(3).unwrap().pid(), 1);
    assert_eq!(a.rekey(2, 5).map(|n| n.0.get()), Some(2));
    a.check().unwrap();
    a.end(5, 0, &mut fresh()).unwrap();
    a.add_child_back(5, 1, small(), &none, 2).unwrap();
    assert_eq!(a.get(5).unwrap().pid(), 2);
    a.check().unwrap();

    // Several at once are numbered all or not at all.
    let mut b = near(1);
    assert_eq!(b.add_copies(2, &[4, 5], &none, &mut placed), refused);
    let moved = b.reparent(10, 1, Actor::Host, &none, 0, &mut fresh());
    assert_eq!(moved, refused, "a subtree of two");
    assert_eq!(b.rekey(2, 4).map(|n| n.0.get()), Some(LAST));
    let mut c = near(2);
    let mut pids = Vec::new();
    c.add_copies(2, &[4, 5], &none, &mut |_, pid, _| pids.push(pid))
        .unwrap();
    assert_eq!(pids, [LAST - 1, LAST]);
    let mut d = near(2);
    d.reparent(10, 1, Actor::Host, &none, 0, &mut fresh())
        .unwrap();
    assert_eq!(d.get(10).unwrap().pid(), LAST - 1);
    assert_eq!(d.get(11).unwrap().pid(), LAST);
    for t in [b, c, d] {
        t.check().unwrap();
    }
}

/// A domain asks for less than a sixteenth of what is left when it asks:
/// the last request that fits is counted, the next is refused and is not.
#[test]
fn a_domain_asks_for_a_part_of_what_is_left() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(64 * MIB, 8)), 0).unwrap();
    t.add_root(9, Spec::default(), 0).unwrap();
    assert_eq!(
        (t.asked_most(), ask(&mut t, 7, 160)),
        (None, Err(Error::NotFound))
    );
    for _ in 0..10 {
        ask(&mut t, 1, 160).unwrap();
    }
    for _ in 0..2 {
        assert_eq!(ask(&mut t, 1, 160 + 15), Err(Error::Budget));
    }
    let ten = Asked {
        root: 1,
        most: 10,
        all: 10,
    };
    assert_eq!(t.asked_most(), Some(ten));
    // Another root still gets some, down to the last ones left; and with
    // more left the first one would too.
    ask(&mut t, 9, 16).unwrap();
    ask(&mut t, 1, 160 + 16).unwrap();
    let mut new = Tree::new();
    new.add_root(1, Spec::default(), 0).unwrap();
    for left in [0, 1, 15] {
        assert_eq!(ask(&mut new, 1, left), Err(Error::Budget), "{left} left");
    }
    FAIL_IN.with(|f| f.set(Some(0)));
    assert_eq!(ask(&mut new, 1, 16), Err(Error::NoMemory));
    FAILED.with(|f| f.set(false));
    assert_eq!(new.asked_most(), None);
    // What takes none is not counted, however often it is asked for.
    for _ in 0..100 {
        assert_eq!(new.may_ask(1, 16), Ok(1));
    }
    assert_eq!(new.asked_most(), None);
    // The count goes with its domain.
    t.end(1, 0, &mut fresh()).unwrap();
    assert_eq!(t.asked_most().map(|a| (a.root, a.all)), Some((9, 1)));
    t.check().unwrap();
}

/// What becomes a domain of its own keeps the count it had, both ways: by
/// promotion, as its parent ends and by the host; what the host moves into
/// another domain asks on that one's.
#[test]
fn domains_that_part_share_their_count() {
    let mut t = Tree::new();
    let mut f = fresh();
    let mut keep = spec(limits(8 * MIB, 1));
    keep.on_parent_end = OnParentEnd::Promote;
    t.add_root(1, spec(limits(64 * MIB, 8)), 0).unwrap();
    t.add_root(9, spec(limits(64 * MIB, 8)), 0).unwrap();
    for id in [2, 3, 4] {
        t.add_child(id, 1, keep.clone(), Actor::Host, &none)
            .unwrap();
    }
    let all = |t: &Tree| t.asked_most().map_or(0, |a| a.all);
    ask(&mut t, 1, 160).unwrap();
    t.reparent(2, HOST, Actor::Cell(1), &none, 0, &mut f)
        .unwrap();
    t.reparent(3, HOST, Actor::Host, &none, 0, &mut f).unwrap();
    // Four asked: of the first, a promoted cell, one the host moved out.
    ask(&mut t, 2, 160).unwrap();
    ask(&mut t, 3, 160).unwrap();
    t.end(1, 0, &mut f).unwrap();
    assert_eq!(all(&t), 4, "the domain born as its parent ended counts");
    for id in [2, 3, 4] {
        assert_eq!(ask(&mut t, id, 4 * 16), Err(Error::Budget), "cell {id}");
    }
    ask(&mut t, 9, 4 * 16).unwrap();
    // Moved into the other's domain, on whose count it asks from then on.
    t.reparent(4, 9, Actor::Host, &none, 0, &mut f).unwrap();
    ask(&mut t, 4, 4 * 16).unwrap();
    assert_eq!(all(&t), 6);
    t.end(2, 0, &mut f).unwrap();
    assert_eq!(all(&t), 6, "one domain is still on it");
    t.reparent(3, 9, Actor::Host, &none, 0, &mut f).unwrap();
    assert_eq!(all(&t), 2, "it went with the last");
    t.check().unwrap();
}

#[test]
fn moves_across_domains_are_the_hosts() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(64 * MIB, 8)), 0).unwrap();
    t.add_root(2, spec(limits(64 * MIB, 8)), 0).unwrap();
    t.add_child(3, 2, spec(limits(8 * MIB, 0)), Actor::Host, &none)
        .unwrap();
    let full = Spec {
        egress: Egress::Full,
        ..spec(limits(8 * MIB, 0))
    };
    assert_eq!(
        t.add_child(4, 1, full, Actor::Host, &none),
        Err(Error::Denied),
        "wider egress"
    );
    t.set_egress(2, Egress::Full, Egress::Full, Actor::Host)
        .unwrap();
    t.set_egress(3, Egress::Full, Egress::Full, Actor::Host)
        .unwrap();
    t.reparent(3, 1, Actor::Host, &none, 0, &mut fresh())
        .unwrap();
    let n = t.get(3).unwrap();
    assert_eq!((n.domain(), n.pid(), n.egress()), (1, 2, &Egress::None));
    assert_eq!(t.reserved(2), Some(Limits::ZERO));
    t.check().unwrap();
}

/// Spec `cell-hierarchy`, "CPU caps per subtree": a cell that names no cap
/// has its parent's, one that names a wider one is refused, and one that
/// moves has the lower of its own and its new parent's from then on.
#[test]
fn a_child_without_a_cap_has_its_parents() {
    let mut t = Tree::new();
    let capped = |memory, cells, cpu_max| Spec {
        cpu_max,
        ..spec(limits(memory * MIB, cells))
    };
    for (root, cap) in [(1, 250), (2, 100), (3, 500)] {
        t.add_root(root, capped(64, 8, cap), 0).unwrap();
    }
    let none_named = u32::MAX;
    let mut add = |id, parent, spec| t.add_child(id, parent, spec, Actor::Host, &none);
    add(4, 1, capped(16, 2, none_named)).unwrap();
    add(5, 4, capped(1, 0, none_named)).unwrap();
    add(6, 4, capped(1, 0, 200)).unwrap();
    assert_eq!(add(7, 1, capped(1, 0, 251)), Err(Error::Denied), "wider");
    let caps = |t: &Tree| [4, 5, 6].map(|id| t.get(id).unwrap().cpu_max());
    assert_eq!(caps(&t), [250, 250, 200]);
    for (to, expected) in [(3, [250, 250, 200]), (2, [100; 3]), (3, [100; 3])] {
        t.reparent(4, to, Actor::Host, &none, 0, &mut fresh())
            .unwrap();
        assert_eq!(caps(&t), expected, "below {to}");
        t.check().unwrap();
    }
}

#[test]
fn labels_and_weights_are_checked() {
    assert!(Label::new(b"tools.v1_a-b").is_ok());
    assert_eq!(Label::new(b"a b"), Err(Error::Invalid));
    assert_eq!(Label::new(&[b'a'; 65]), Err(Error::Invalid));
    let mut t = Tree::new();
    let heavy = Spec {
        weight: 10_001,
        ..Spec::default()
    };
    assert_eq!(t.add_root(1, heavy, 0), Err(Error::Invalid));
    assert_eq!(t.add_root(HOST, Spec::default(), 0), Err(Error::Invalid));
    t.add_root(1, spec(limits(MIB, 1)), 0).unwrap();
    let labelled = Spec {
        label: Label::new(b"tools").unwrap(),
        weight: 250,
        egress: Egress::Full,
        ..spec(limits(MIB, 0))
    };
    t.add_root(3, labelled.clone(), 0).unwrap();
    let back = t.spec(3).unwrap();
    assert_eq!(
        back,
        Spec {
            ceiling: Some(Egress::Full),
            ..labelled
        },
        "a node gives back its spec"
    );
    let set = Spec {
        cpus: 0b1100,
        ..spec(limits(0, 0))
    };
    assert_eq!(
        t.add_child(2, 1, set, Actor::Host, &none),
        Err(Error::Invalid)
    );
}

/// Design D17: an exclusive CPU set belongs to a root; a root moved under
/// a parent of another domain leaves its set and runs on that domain's
/// CPUs, and keeps none if it is made a root again, unless it is given
/// one there; a cell under a parent is given none.
#[test]
fn exclusive_sets_stay_with_roots() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(8 * MIB, 1)), 0).unwrap();
    let set = Spec {
        cpus: 0b1100,
        ..spec(limits(MIB, 0))
    };
    t.add_root(2, set, 0).unwrap();
    assert_eq!(t.get(2).unwrap().cpus(), 0b1100);
    t.reparent(2, 1, Actor::Host, &none, 0, &mut fresh())
        .unwrap();
    assert_eq!(t.get(2).unwrap().cpus(), 0, "in domain 1 now");
    assert_eq!(t.set_cpus(2, 0b11), Err(Error::Invalid), "not a root");
    t.reparent(2, HOST, Actor::Host, &none, 0, &mut fresh())
        .unwrap();
    assert_eq!(t.get(2).unwrap().cpus(), 0);
    t.set_cpus(2, 0b110).unwrap();
    assert_eq!(t.get(2).unwrap().cpus(), 0b110);
    assert_eq!(t.get(1).unwrap().cpus(), 0, "no other root's");
    t.set_cpus(2, 0).unwrap();
    assert_eq!(t.get(2).unwrap().cpus(), 0);
    assert_eq!(t.set_cpus(9, 0b110), Err(Error::NotFound));
    t.check().unwrap();
}

#[test]
fn rules_order_and_intersect() {
    let web = rule(Proto::Tcp, [140, 82, 112, 0], 20, 443, 443);
    let any = rule(Proto::Any, [140, 82, 0, 0], 16, 0, u16::MAX);
    let wide = Egress::rules(&[any]).unwrap();
    let narrow = Egress::rules(&[web]).unwrap();
    assert!(narrow.within(&wide) && !wide.within(&narrow));
    assert!(Egress::None.within(&narrow) && narrow.within(&Egress::Full));
    assert!(!Egress::Full.within(&wide));
    assert_eq!(wide.intersect(&narrow).unwrap(), narrow);
    assert_eq!(Egress::Full.intersect(&wide).unwrap(), wide);
    assert!(narrow.allows(Proto::Tcp, [140, 82, 121, 4], 443));
    assert!(!narrow.allows(Proto::Udp, [140, 82, 121, 4], 443));
    assert!(!narrow.allows(Proto::Tcp, [140, 82, 128, 4], 443));
    let udp = Egress::rules(&[rule(Proto::Udp, [0; 4], 0, 53, 53)]).unwrap();
    assert_eq!(udp.intersect(&narrow).unwrap(), Egress::None);
    assert_eq!(Rule::new(Proto::Tcp, [0; 4], 33, 1, 1), None);
    assert_eq!(Rule::new(Proto::Tcp, [0; 4], 8, 2, 1), None);
    let too_many = vec![web; RULES_MAX + 1];
    assert_eq!(Egress::rules(&too_many), Err(Error::Invalid));
}

/// TCP to one of a few endpoints, opening the deny floor.
fn opening(host: u8) -> Rule {
    let r = rule(Proto::Tcp, [10, 0, host, 1], 32, 100, 100);
    r.opening().unwrap()
}

/// Change `floor-openings-per-cell`, design D1 and D2: a rule opens the
/// floor for one TCP endpoint or not at all; the order of policies does
/// not see it; `full` is within every address, protocol and port, all of
/// them, and nothing less.
#[test]
fn an_opening_is_one_endpoint_and_no_wider() {
    for r in [
        rule(Proto::Any, [10, 0, 0, 1], 32, 100, 100),
        rule(Proto::Udp, [10, 0, 0, 1], 32, 100, 100),
        rule(Proto::Tcp, [10, 0, 0, 0], 31, 100, 100),
        rule(Proto::Tcp, [10, 0, 0, 1], 32, 100, 101),
    ] {
        assert_eq!(r.opening(), None, "{r:?}");
    }
    let policy = |rules: &[Rule]| Egress::rules(rules).unwrap();
    let (open, shut) = (opening(0), rule(Proto::Tcp, [10, 0, 0, 1], 32, 100, 100));
    let (o, s) = (policy(&[open]), policy(&[shut]));
    assert!(o.within(&s) && s.within(&o));
    let to = [10, 0, 0, 1];
    assert!(o.opens(Proto::Tcp, to, 100) && o.allows(Proto::Tcp, to, 100));
    assert!(!o.opens(Proto::Udp, to, 100) && !o.opens(Proto::Tcp, to, 101));
    assert!(!s.opens(Proto::Tcp, to, 100));
    assert_eq!(o.intersect(&s).unwrap(), s, "both must have it");
    assert_eq!(Egress::Full.intersect(&o).unwrap(), s);
    // A wider rule without the mark does not take its place.
    let wide = rule(Proto::Any, [10, 0, 0, 0], 8, 0, u16::MAX);
    for both in [policy(&[wide, open]), policy(&[open, wide])] {
        assert!(both.intersect(&both).unwrap().opens(Proto::Tcp, to, 100));
    }
    // `full` against rules as wide, or nearly.
    let all = rule(Proto::Any, [0; 4], 0, 0, u16::MAX);
    assert!(Egress::Full.within(&policy(&[open, all])));
    let half = [
        rule(Proto::Any, [0; 4], 1, 0, u16::MAX),
        rule(Proto::Any, [128, 0, 0, 0], 1, 0, u16::MAX),
    ];
    assert!(!Egress::Full.within(&policy(&half)), "refused in doubt");
    for near in [
        rule(Proto::Any, [0; 4], 0, 1, u16::MAX),
        rule(Proto::Any, [0; 4], 0, 0, u16::MAX - 1),
        rule(Proto::Tcp, [0; 4], 0, 0, u16::MAX),
    ] {
        assert!(!Egress::Full.within(&policy(&[near])), "{near:?}");
    }
}

/// Design D3 and D4 of `floor-openings-per-cell`: who has an opening after
/// each request.
#[test]
fn openings_follow_the_parents() {
    let (model, to) = (opening(0), ([10, 0, 0, 1], 100));
    let shut = rule(Proto::Tcp, to.0, 32, to.1, to.1);
    let range = rule(Proto::Tcp, [10, 0, 0, 0], 8, 0, u16::MAX);
    let policy = |rules: &[Rule]| Egress::rules(rules).unwrap();
    let opens = |t: &Tree, id: u32| (t.get(id).unwrap().egress()).opens(Proto::Tcp, to.0, to.1);
    let with = |egress: &Egress, memory: u64| Spec {
        egress: egress.clone(),
        ceiling: None,
        ..spec(limits(memory, memory as u32 / MIB as u32))
    };
    let mut t = Tree::new();
    let host = Actor::Host;
    let (o, s) = (policy(&[model]), policy(&[shut]));
    t.add_root(1, with(&policy(&[range, model]), 64 * MIB), 0)
        .unwrap();
    // Whoever asks and whatever it says: the parent's.
    t.add_child(2, 1, with(&s, 8 * MIB), Actor::Cell(1), &none)
        .unwrap();
    t.add_child(3, 1, with(&policy(&[range]), 8 * MIB), host, &none)
        .unwrap();
    t.add_child(4, 3, with(&o, MIB), host, &none).unwrap();
    assert!(opens(&t, 1) && opens(&t, 2));
    assert!(!opens(&t, 3), "a range that holds the model");
    assert!(!opens(&t, 4), "its parent has none");
    assert_eq!(
        t.add_child(5, 1, with(&Egress::Full, MIB), host, &none),
        Err(Error::Denied)
    );
    // The host's `policy` of a child: refused what its parent lacks.
    let denied = Err(Error::Denied);
    assert_eq!(t.set_egress(4, o.clone(), o.clone(), host), denied);
    assert_eq!(t.set_egress(2, s.clone(), s.clone(), host), Ok(()));
    assert!(opens(&t, 2), "from its parent");
    // Narrowed by its parent, a cell keeps what it had.
    let by = Actor::Cell(1);
    assert_eq!(t.set_egress(2, s.clone(), s.clone(), by), Ok(()));
    assert!(opens(&t, 2));
    assert_eq!(t.set_egress(3, s.clone(), s.clone(), by), Ok(()));
    assert!(!opens(&t, 3), "it had none, though its parent does");
    assert_eq!(t.set_egress(3, o.clone(), o.clone(), by), denied);
    // Moved: where both have it.
    let mut ids = 100..;
    let mut fresh = || ids.next().unwrap();
    t.add_root(6, with(&Egress::Full, 64 * MIB), 0).unwrap();
    t.reparent(2, HOST, host, &none, 0, &mut fresh).unwrap();
    assert!(opens(&t, 2), "a root as it was");
    t.reparent(2, 1, host, &none, 0, &mut fresh).unwrap();
    assert!(opens(&t, 2));
    t.reparent(2, 6, host, &none, 0, &mut fresh).unwrap();
    assert!(!opens(&t, 2), "`full` opens nothing");
    // Given late, it does not reach the children there are.
    t.add_root(7, with(&s, 64 * MIB), 0).unwrap();
    t.add_child(8, 7, with(&s, MIB), host, &none).unwrap();
    t.set_egress(7, o.clone(), o, host).unwrap();
    assert!(opens(&t, 7) && !opens(&t, 8));
    t.set_egress(8, s.clone(), s.clone(), host).unwrap();
    assert!(opens(&t, 8));
    // And taken away, it goes from the whole subtree.
    t.set_egress(7, s.clone(), s, host).unwrap();
    assert!(!opens(&t, 7) && !opens(&t, 8));
    t.check().unwrap();
}

// Property tests.

fn arb_rule() -> impl Strategy<Value = Rule> {
    (
        prop_oneof![Just(Proto::Tcp), Just(Proto::Udp), Just(Proto::Any)],
        // Few networks, so that rules often meet.
        (0u8..4, 0u8..4),
        prop_oneof![Just(0u8), Just(8), Just(16), Just(24), Just(32)],
        (0u16..8, 0u16..8),
    )
        .prop_map(|(proto, (a, b), prefix, (p, q))| {
            rule(proto, [10, a, b, 1], prefix, p.min(q) * 100, p.max(q) * 100)
        })
}

fn arb_egress() -> impl Strategy<Value = Egress> {
    let rule = || prop_oneof![3 => arb_rule(), 1 => (0u8..2).prop_map(opening)];
    prop_oneof![
        Just(Egress::None),
        Just(Egress::Full),
        prop::collection::vec(rule(), 1..4).prop_map(|r| Egress::rules(&r).unwrap()),
    ]
}

proptest! {
    /// Narrowing is transitive, the intersection is within both policies,
    /// and a policy within another allows nothing the other does not. It
    /// opens of the floor what both do.
    #[test]
    fn narrowing_is_transitive(
        a in arb_egress(),
        b in arb_egress(),
        c in arb_egress(),
        probes in prop::collection::vec((any::<bool>(), 0u8..4, 0u8..4, 0u16..800), 16),
    ) {
        if a.within(&b) && b.within(&c) {
            prop_assert!(a.within(&c));
        }
        let ab = a.intersect(&b).unwrap();
        prop_assert!(ab.within(&a) && ab.within(&b));
        prop_assert!(a.within(&a));
        for host in 0..2 {
            let opens = |e: &Egress| e.opens(Proto::Tcp, [10, 0, host, 1], 100);
            prop_assert_eq!(opens(&ab), opens(&a) && opens(&b));
            prop_assert_eq!(opens(&b.intersect(&a).unwrap()), opens(&ab));
        }
        for (tcp, x, y, port) in probes {
            let proto = if tcp { Proto::Tcp } else { Proto::Udp };
            let addr = [10, x, y, 1];
            if a.within(&b) && a.allows(proto, addr, port) {
                prop_assert!(b.allows(proto, addr, port));
            }
            prop_assert_eq!(
                ab.allows(proto, addr, port),
                a.allows(proto, addr, port) && b.allows(proto, addr, port)
            );
        }
    }
}

#[derive(Debug, Clone)]
enum Op {
    Root(Limits),
    /// A child of the first cell, asked by the second (`None`: the host),
    /// taking eighths of the parent's free budget, with a policy within the
    /// parent's or not.
    Child(usize, Option<usize>, u8, bool, Egress, bool),
    Copies(usize, u8),
    Reparent(usize, Option<usize>, Option<usize>),
    End(usize),
    SetLimits(usize, Option<usize>, Limits),
    SetEgress(usize, Option<usize>, Egress),
    Rekey(usize),
    /// A module policy for the cell, with eighths of its free budget and
    /// the host as approver or not.
    SetModules(usize, u8, bool),
    /// A module child of the first cell, asked by the second, taking
    /// eighths of what is left of the parent's module budget.
    Module(usize, Option<usize>, u8),
    /// A network budget for the cell (`None`: none of its own), in
    /// KiB/s and connections (design D1 of `add-budgets-v2`).
    SetNet(usize, Option<(u64, u32)>),
    /// A deadline for the cell, its clock running or not.
    SetDeadline(usize, Option<u64>, bool),
    /// A walk's top: sealed, then marked or not (design D1 of
    /// `tree-in-parts`).
    Seal(usize, bool),
    /// The cell's walk ends, if no dead node is left under no top.
    Clear(usize),
}

fn arb_limits() -> impl Strategy<Value = Limits> {
    (
        prop_oneof![1 => Just(u64::MAX), 4 => (0u64..64).prop_map(|m| m * MIB)],
        prop_oneof![1 => Just(u64::MAX), 4 => 0u64..10_000],
        prop_oneof![1 => Just(u32::MAX), 4 => 0u32..64],
        prop_oneof![1 => Just(u32::MAX), 4 => 0u32..12],
    )
        .prop_map(|(memory, cpu_ns, sockets, cells)| Limits {
            memory,
            cpu_ns,
            sockets,
            cells,
        })
}

fn arb_op() -> impl Strategy<Value = Op> {
    let i = || 0usize..64;
    prop_oneof![
        1 => arb_limits().prop_map(Op::Root),
        6 => (i(), prop::option::of(i()), 0u8..=8, any::<bool>(), arb_egress(), prop::bool::weighted(0.8))
            .prop_map(|(p, by, f, promote, e, within)| Op::Child(p, by, f, promote, e, within)),
        1 => (i(), 1u8..4).prop_map(|(s, n)| Op::Copies(s, n)),
        2 => (i(), prop::option::of(i()), prop::option::of(i()))
            .prop_map(|(c, to, by)| Op::Reparent(c, to, by)),
        2 => i().prop_map(Op::End),
        1 => (i(), prop::option::of(i()), arb_limits()).prop_map(|(c, by, l)| Op::SetLimits(c, by, l)),
        1 => (i(), prop::option::of(i()), arb_egress()).prop_map(|(c, by, e)| Op::SetEgress(c, by, e)),
        1 => i().prop_map(Op::Rekey),
        2 => (i(), 0u8..=8, any::<bool>()).prop_map(|(c, f, h)| Op::SetModules(c, f, h)),
        4 => (i(), prop::option::of(i()), 0u8..=8).prop_map(|(p, by, f)| Op::Module(p, by, f)),
        3 => (i(), prop::option::of((0u64..64, 0u32..8))).prop_map(|(c, n)| Op::SetNet(c, n)),
        1 => (i(), prop::option::of(0u64..100), any::<bool>())
            .prop_map(|(c, d, live)| Op::SetDeadline(c, d, live)),
        1 => (i(), any::<bool>()).prop_map(|(c, m)| Op::Seal(c, m)),
        1 => i().prop_map(Op::Clear),
    ]
}

/// `x` in eighths, no limit staying none.
fn eighths(x: u64, f: u8) -> u64 {
    if x == u64::MAX {
        x
    } else {
        x / 8 * u64::from(f)
    }
}

/// What a cell uses itself in the property tests: a little, by identifier.
fn usage(id: u32) -> Limits {
    Limits {
        memory: u64::from(id % 3) * MIB,
        cpu_ns: u64::from(id % 5),
        sockets: id % 2,
        cells: 0,
    }
}

/// Runs `op` on `t`, with identifiers from `next`. New domains take
/// identifiers from the same counter, as the kernel's do: a root's domain
/// is its identifier, so a separate counter would reuse a domain.
fn apply(t: &mut Tree, op: &Op, next: &mut u32) -> Result<(), Error> {
    let ids: Vec<u32> = t.iter().map(|n| n.id()).collect();
    let pick = |i: usize| ids.get(i % ids.len().max(1)).copied().unwrap_or(1);
    let actor = |i: Option<usize>| i.map_or(Actor::Host, |i| Actor::Cell(pick(i)));
    // Room for the copies of one operation.
    *next += 4;
    let id = *next;
    let mut fresh = || {
        *next += 1;
        *next
    };
    match op {
        Op::Root(l) => t.add_root(id, spec(*l), 0).map(|_| ()),
        Op::Child(p, by, f, promote, e, within) => {
            let parent = pick(*p);
            let Some(n) = t.get(parent) else {
                return Err(Error::NotFound);
            };
            let free = t.free_budget(parent, usage(parent)).unwrap();
            let part = |x: u64| eighths(x, *f);
            let l = Limits {
                memory: part(free.memory),
                cpu_ns: part(free.cpu_ns),
                sockets: part(u64::from(free.sockets)) as u32,
                cells: (part(u64::from(free.cells)) as u32).saturating_sub(1),
            };
            let egress = if *within {
                e.intersect(n.egress())?
            } else {
                e.clone()
            };
            let s = Spec {
                on_parent_end: if *promote {
                    OnParentEnd::Promote
                } else {
                    OnParentEnd::Cascade
                },
                egress,
                ..spec(l)
            };
            t.add_child(id, parent, s, actor(*by), &usage)
        }
        Op::Copies(s, n) => {
            let ids: Vec<u32> = (0..u32::from(*n)).map(|k| id + k).collect();
            t.add_copies(pick(*s), &ids, &usage, &mut |_, _, _| {})
        }
        Op::Reparent(c, to, by) => {
            let to = to.map_or(HOST, pick);
            t.reparent(pick(*c), to, actor(*by), &usage, 0, &mut fresh)
        }
        Op::End(c) => t.end(pick(*c), 0, &mut fresh).map(|_| ()),
        Op::SetLimits(c, by, l) => t.set_limits(pick(*c), *l, actor(*by), &usage),
        Op::SetEgress(c, by, e) => t.set_egress(pick(*c), e.clone(), e.clone(), actor(*by)),
        Op::Rekey(c) => {
            t.rekey(pick(*c), id);
            Ok(())
        }
        Op::SetModules(c, f, host) => {
            use crate::modules::{Approver, Budget, Caps, Entry, Policy};
            let c = pick(*c);
            let Some(free) = t.free_budget(c, usage(c)) else {
                return Err(Error::NotFound);
            };
            let budget = Budget {
                children: free.cells.min(u32::from(*f) / 2),
                memory: eighths(free.memory, *f),
                cpu_ns: eighths(free.cpu_ns, *f),
                sockets: eighths(u64::from(free.sockets), *f) as u32,
            };
            let entry = Entry {
                module: Label::new(b"python")?,
                version: Label::default(),
                caps: Caps::NONE,
                ask: false,
                egress_granted: false,
                unsigned: false,
            };
            let approver = if *host {
                Approver::Host
            } else {
                Approver::Parent
            };
            t.set_modules(
                c,
                Policy::new(budget, approver, &[entry])?,
                Actor::Host,
                &usage,
            )
        }
        Op::Module(p, by, f) => {
            // Among the cells with a module budget, if any.
            let with: Vec<u32> = t
                .iter()
                .filter(|n| n.modules().budget().children > 0)
                .map(|n| n.id())
                .collect();
            let parent = with
                .get(*p % with.len().max(1))
                .copied()
                .unwrap_or(pick(*p));
            let Some(left) = t.modules_left(parent) else {
                return Err(Error::NotFound);
            };
            let l = Limits {
                memory: eighths(left.memory, *f),
                cpu_ns: eighths(left.cpu_ns, *f),
                sockets: eighths(u64::from(left.sockets), *f) as u32,
                cells: u32::from(*f == 8).min(left.children.saturating_sub(1)),
            };
            let egress = t.get(parent).unwrap().egress().clone();
            t.add_module(id, parent, Spec { egress, ..spec(l) }, actor(*by))
        }
        Op::SetNet(c, n) => t.set_net(
            pick(*c),
            n.map(|(kib, conns)| NetBudget {
                bps: kib << 10,
                conns,
            }),
        ),
        Op::SetDeadline(c, d, live) => {
            t.set_deadline(pick(*c), d.map(|ns| (ns, OnDeadline::Kill)), 0, *live)
        }
        Op::Seal(c, mark) => {
            t.seal(pick(*c))?;
            match mark {
                true => t.mark(pick(*c)),
                false => Ok(()),
            }
        }
        Op::Clear(c) => {
            // A walk clears its top once it removed the dead nodes.
            let mut cleared = t.clone();
            cleared.clear(pick(*c))?;
            if cleared.check().is_err() {
                return Err(Error::Invalid);
            }
            *t = cleared;
            Ok(())
        }
    }
}

/// The card budgets carved from no owner, together: rates and
/// connections.
fn card(t: &Tree) -> (u64, u64) {
    t.iter()
        .filter(|n| n.is_root() || t.owner(n.parent()).is_none())
        .filter_map(|n| t.net(n.id()))
        .fold((0, 0), |(r, c), b| {
            (r.saturating_add(b.bps), c + u64::from(b.conns))
        })
}

/// The budget invariants beyond [`Tree::check`]: no subtree holds more
/// than its root's limits, summing what each of its cells may use itself.
fn budgets_hold(t: &Tree) {
    for root in t.iter().filter(|n| n.is_root()) {
        let sub = t.subtree(root.id()).unwrap();
        let held = sub
            .iter()
            .map(|&c| t.own(c).unwrap().memory)
            .fold(0u64, u64::saturating_add);
        if root.limits().memory != u64::MAX {
            assert!(
                held <= root.limits().memory,
                "a subtree holds more than its root"
            );
        }
        for &c in &sub {
            let (n, r) = (t.get(c).unwrap(), t.reserved(c).unwrap());
            assert!(r.memory <= n.limits().memory && r.cells <= n.limits().cells);
        }
        // What the owners in a subtree hold for their own cells is within
        // what its root's owner was given.
        if let Some(b) = t.owner(root.id()).and_then(|o| t.net(o)) {
            let own = sub
                .iter()
                .filter_map(|&c| t.own_net(c))
                .fold((0u64, 0u32), |(r, n), o| {
                    (r.saturating_add(o.bps), n.saturating_add(o.conns))
                });
            assert!(
                (b.bps == u64::MAX || own.0 <= b.bps) && (b.conns == u32::MAX || own.1 <= b.conns),
                "a subtree holds more of the card than its root"
            );
        }
    }
}

/// What the sockets follow of a tree, kept by its notes of what changed:
/// each cell's parent and what is left of its network budget.
#[derive(Default)]
pub(crate) struct Followed(std::collections::BTreeMap<u32, (u32, Option<NetBudget>)>);

impl Followed {
    /// Follows the cells touched, and holds the result against the walk
    /// over the whole tree they take the place of.
    pub(crate) fn follow(&mut self, t: &mut Tree) {
        let touched = t.take_touched();
        let of = |n: &Node| (n.id(), (n.parent(), t.own_net(n.id())));
        let whole = || t.iter().map(of).collect();
        if !t.has_nets() {
            self.0.clear();
            return;
        } else if touched.all {
            self.0 = whole();
        }
        for id in touched.cells {
            match t.get(id) {
                Some(n) => self.0.insert(id, of(n).1),
                None => self.0.remove(&id),
            };
        }
        assert_eq!(self.0, whole(), "the notes and the whole tree differ");
    }
}

/// Up to 32 cells are noted one by one; one more, and the whole tree is
/// followed, once.
#[test]
fn many_changes_are_followed_whole() {
    let mut t = Tree::new();
    t.add_root(1, spec(timed(64 * MIB, 100_000, 100)), 0)
        .unwrap();
    t.set_net(1, Some(NetBudget { bps: 1, conns: 1 })).unwrap();
    assert!(t.take_touched().all, "the first budget");
    let mut next = 1;
    for (many, all) in [(32, false), (33, true), (1, false)] {
        let ids: Vec<u32> = (next + 1..=next + many).collect();
        next += many;
        for &id in &ids {
            t.add_child(id, 1, spec(Limits::ZERO), Actor::Host, &|_| Limits::ZERO)
                .unwrap();
        }
        let touched = t.take_touched();
        assert_eq!(touched.all, all, "{many} cells");
        assert_eq!(touched.cells, if all { vec![] } else { ids });
    }
}

/// A subtree narrowed or moved asks for the room of each step before it
/// takes any, and refused at any of them it has changed nothing. Cells
/// whose policies stay ask for none.
#[test]
fn policies_narrowed_without_room_change_nothing() {
    let list = |net: [u8; 4], prefix| {
        let ports = (1..=8).map(|p| Rule::new(Proto::Tcp, net, prefix, p, p).unwrap());
        Egress::rules(&ports.collect::<Vec<_>>()).unwrap()
    };
    let (wide, narrow) = (list([10, 0, 0, 0], 8), list([10, 1, 0, 0], 16));
    let mut t = Tree::new();
    let root = Spec {
        egress: wide.clone(),
        ..spec(limits(64 * MIB, 64))
    };
    t.add_root(1, root, 0).unwrap();
    let none = |_: u32| Limits::ZERO;
    for (id, parent, mib, cells, egress) in [
        (2, 1, 8, 8, &wide),
        (3, 1, 16, 16, &narrow),
        (4, 2, 1, 0, &wide),
        (5, 2, 1, 0, &Egress::None),
        (6, 2, 1, 0, &wide),
    ] {
        let s = Spec {
            egress: egress.clone(),
            ..spec(limits(mib * MIB, cells))
        };
        t.add_child(id, parent, s, Actor::Host, &none).unwrap();
    }
    let before = t.clone();
    type Plan<'a> = &'a dyn Fn(&mut Tree, Room) -> Result<Change, Error>;
    let narrowed: Plan =
        &|t, hold| t.plan_egress(2, narrow.clone(), narrow.clone(), Actor::Cell(1), hold);
    let moved: Plan = &|t, hold| t.plan_reparent(2, 3, Actor::Cell(1), &none, 0, &mut || 999, hold);
    for plan in [narrowed, moved] {
        let mut asked = 0;
        for k in 0.. {
            let mut t = before.clone();
            asked = 0;
            let change = plan(&mut t, &mut |bytes| {
                assert!(bytes > 0);
                asked += 1;
                asked <= k
            });
            assert_eq!(t, before, "planned, not made");
            match change {
                Err(e) => assert_eq!((e, asked), (Error::NoMemory, k + 1)),
                Ok(change) => {
                    t.make(change);
                    for id in [2, 4, 6] {
                        assert_eq!(t.get(id).unwrap().egress(), &narrow);
                    }
                    assert_eq!(t.get(5).unwrap().egress(), &Egress::None);
                    t.check().unwrap();
                    break;
                }
            }
        }
        assert!(asked > 3, "a step for each cell that changes: {asked}");
    }
}

/// Moved under a cell with a CPU cap, each cell of a subtree gets the
/// smaller of its own cap and that one, without room for any policy, and
/// keeps what happens to it when its parent ends.
#[test]
fn a_lower_cap_takes_no_policy() {
    let none = |_: u32| Limits::ZERO;
    let mut t = Tree::new();
    let with = |mib, cells, cpu_max| Spec {
        cpu_max,
        ..spec(limits(mib * MIB, cells))
    };
    t.add_root(1, with(64, 64, u32::MAX), 0).unwrap();
    for (id, parent, mib, cells, cap) in [
        (2, 1, 32, 32, u32::MAX),
        (3, 1, 16, 16, 500),
        (4, 2, 4, 1, u32::MAX),
        (5, 4, 1, 0, 200),
    ] {
        let s = with(mib, cells, cap);
        t.add_child(id, parent, s, Actor::Host, &none).unwrap();
    }
    t.set_on_parent_end(5, OnParentEnd::Promote, Actor::Host)
        .unwrap();
    // Room for the list of the cells alone.
    let mut hold = |bytes| bytes < 64;
    let change = t
        .plan_reparent(4, 3, Actor::Cell(1), &none, 0, &mut || 999, &mut hold)
        .expect("no policy to make");
    t.make(change);
    let of = |id| {
        let n = t.get(id).unwrap();
        let s = t.standing(n);
        (s.depth, s.cpu_max, n.on_parent_end())
    };
    assert_eq!(of(4), (3, 500, OnParentEnd::Cascade));
    assert_eq!(of(5), (4, 200, OnParentEnd::Promote), "the smaller stays");
    t.check().unwrap();
}

/// Copies share their policies, and the narrowed ones: a hundred take no
/// more steps that make one than one does, narrowed or moved, with a cell
/// of other policies among them.
#[test]
fn cells_that_share_a_policy_share_the_narrowed_one() {
    let net = |net, prefix| {
        let rule = Rule::new(Proto::Tcp, net, prefix, 1, 9).unwrap();
        Egress::rules(&[rule]).unwrap()
    };
    let (wide, narrow) = (net([10, 0, 0, 0], 8), net([10, 1, 0, 0], 16));
    let other = net([10, 1, 2, 0], 24);
    let none = |_: u32| Limits::ZERO;
    let steps = |copies: u32| {
        let mut t = Tree::new();
        let with = |mib, cells, egress: &Egress| Spec {
            egress: egress.clone(),
            ..spec(limits(mib * MIB, cells))
        };
        t.add_root(1, with(1024, 512, &wide), 0).unwrap();
        for (id, parent, mib, cells, egress) in [
            (2, 1, 256, 200, &wide),
            (3, 1, 512, 256, &narrow),
            (4, 2, 1, 0, &wide),
            (5, 2, 1, 0, &other),
        ] {
            let s = with(mib, cells, egress);
            t.add_child(id, parent, s, Actor::Host, &none).unwrap();
        }
        let ids: Vec<u32> = (10..10 + copies).collect();
        t.add_copies(4, &ids, &none, &mut |_, _, _| {}).unwrap();
        let mut asked = [0; 3];
        let mut narrowed = t.clone();
        let e = narrow.clone();
        let change = narrowed.plan_egress(2, e.clone(), e, Actor::Cell(1), &mut |_| {
            asked[0] += 1;
            true
        });
        let mut change = change.unwrap();
        // The networks that follow: not that of 5, narrower already.
        let changed: Vec<u32> = [2, 4].into_iter().chain(10..10 + copies).collect();
        assert_eq!(narrowed.repoliced(&mut change), changed);
        narrowed.make(change);
        // Nothing below has more left to lose: no list of the cells.
        let e = narrow.clone();
        let again = narrowed.plan_egress(2, e.clone(), e, Actor::Cell(1), &mut |bytes| {
            asked[2] += bytes;
            true
        });
        let mut again = again.unwrap();
        assert_eq!(narrowed.repoliced(&mut again), [], "no network to reach");
        narrowed.make(again);
        let change = t.plan_reparent(2, 3, Actor::Cell(1), &none, 0, &mut || 999, &mut |_| {
            asked[1] += 1;
            true
        });
        let mut change = change.unwrap();
        assert_eq!(t.repoliced(&mut change), changed, "moved");
        t.make(change);
        for t in [narrowed, t] {
            for &id in ids.iter().chain(&[2, 4]) {
                assert_eq!(t.get(id).unwrap().egress(), &narrow);
            }
            assert_eq!(t.get(5).unwrap().egress(), &other);
            t.check().unwrap();
        }
        asked
    };
    assert_eq!(steps(100), steps(1));
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    /// Budgets never go negative or over the root, and every refused
    /// operation leaves the tree as it was.
    #[test]
    fn budgets_hold_under_any_operations(ops in prop::collection::vec(arb_op(), 1..60)) {
        let mut t = Tree::new();
        t.add_root(1, spec(timed(64 * MIB, 100_000, 32)), 0).unwrap();
        t.set_net(1, Some(NetBudget { bps: 256 << 10, conns: 32 })).unwrap();
        let mut next = 1;
        let mut followed = Followed::default();
        for op in &ops {
            let before = t.clone();
            if apply(&mut t, op, &mut next).is_err() {
                prop_assert_eq!(&t, &before, "{:?} failed but changed the tree", op);
            }
            prop_assert_eq!(t.check(), Ok(()), "after {:?}", op);
            budgets_hold(&t);
            followed.follow(&mut t);
            // A promotion moves budget, never creates it (design D1 of
            // `add-budgets-v2`).
            if matches!(op, Op::End(_) | Op::Reparent(_, _, Some(_))) {
                prop_assert!(card(&t) <= card(&before), "{:?} created card budget", op);
            }
        }
    }

    /// Each cell of a subtree gets what it would have if it were narrowed
    /// alone, whoever shares its policies.
    #[test]
    fn narrowed_together_as_one_by_one(ops in prop::collection::vec(arb_op(), 1..60)) {
        let mut t = Tree::new();
        t.add_root(1, spec(timed(64 * MIB, 100_000, 32)), 0).unwrap();
        let mut next = 1;
        for op in &ops {
            let before = t.clone();
            if apply(&mut t, op, &mut next).is_err() || !matches!(op, Op::SetEgress(..) | Op::Reparent(_, Some(_), _)) {
                continue;
            }
            for n in t.iter() {
                let (old, p) = (before.get(n.id()).unwrap(), n.parent());
                if p == HOST || (old.egress(), old.ceiling()) == (n.egress(), n.ceiling()) {
                    continue;
                }
                // The one asked for, or what its own parent's allow it.
                let above = t.get(p).unwrap();
                let alone = match old.egress().stays_below(above.egress()) {
                    true => old.egress().clone(),
                    false => old.egress().intersect(above.egress()).unwrap(),
                };
                let asked = matches!(op, Op::SetEgress(_, _, e) if n.egress().within(e));
                prop_assert!(asked || *n.egress() == alone, "{:?} for {:?}", n, op);
                prop_assert_eq!((n.label(), n.cpu_max(), n.weight()), (old.label(), old.cpu_max().min(above.cpu_max()), old.weight()));
            }
        }
    }

    /// Every operation with any one of its allocations made to fail
    /// reports it and leaves the tree unchanged.
    #[test]
    fn failed_allocations_change_nothing(ops in prop::collection::vec(arb_op(), 1..40)) {
        let mut t = Tree::new();
        t.add_root(1, spec(timed(64 * MIB, 100_000, 32)), 0).unwrap();
        t.set_net(1, Some(NetBudget { bps: 256 << 10, conns: 32 })).unwrap();
        let mut next = 1;
        for op in &ops {
            for k in 0.. {
                let before = t.clone();
                let n = next;
                FAIL_IN.with(|f| f.set(Some(k)));
                let r = apply(&mut t, op, &mut next);
                FAIL_IN.with(|f| f.set(None));
                let failed = FAILED.with(|f| f.replace(false));
                if failed && r.is_err() {
                    prop_assert_eq!(r, Err(Error::NoMemory));
                    prop_assert_eq!(&t, &before, "{:?} changed the tree", op);
                    next = n;
                    continue;
                }
                prop_assert_eq!(t.check(), Ok(()));
                break;
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, ..ProptestConfig::default() })]

    /// Whatever order cells ask, part, end, move and are resumed in, the
    /// domains that came out of one another ask for no more than one could,
    /// and their count is there as long as one of them is.
    #[test]
    fn a_family_asks_as_one_domain(
        ops in prop::collection::vec(prop_oneof![
            2 => (0usize..64).prop_map(Err),
            3 => arb_op().prop_map(Ok),
        ], 1..80),
    ) {
        use std::collections::BTreeMap;
        let mut t = Tree::new();
        for id in 1..=3 {
            t.add_root(id, spec(timed(64 * MIB, 100_000, 32)), 0).unwrap();
        }
        let mut next = 3;
        // Each domain's family, and what each family asked for.
        let mut family: BTreeMap<u32, u32> = (1..=3).map(|d| (d, d)).collect();
        let mut asked: BTreeMap<u32, u32> = BTreeMap::new();
        let mut left = 16 * 8;
        for op in &ops {
            let before = t.clone();
            match op {
                Err(i) => {
                    let ids: Vec<u32> = t.iter().map(Node::id).collect();
                    let Some(&by) = ids.get(i % ids.len().max(1)) else { continue };
                    let n = asked.entry(family[&t.domain(by).unwrap()]).or_default();
                    let fits = *n < left / 16;
                    prop_assert_eq!(ask(&mut t, by, left).is_ok(), fits, "{} of {}", n, left);
                    *n += u32::from(fits);
                    left -= u32::from(fits);
                }
                Ok(op) => {
                    let _ = apply(&mut t, op, &mut next);
                    for (d, _) in t.domains() {
                        if family.contains_key(&d) {
                            continue;
                        }
                        // Where the cells of a new domain were before.
                        let mut cells = t.iter().filter(|n| n.domain() == d);
                        let from = cells.find_map(|n| before.domain(n.id()));
                        let f = from.map_or(d, |from| family[&from]);
                        family.insert(d, f);
                        if matches!(op, Op::End(_)) {
                            *asked.entry(f).or_default() += 1;
                        }
                    }
                }
            }
            let live: Vec<u32> = t.domains().map(|(d, _)| family[&d]).collect();
            asked.retain(|f, n| live.contains(f) && *n > 0);
            let most = t.asked_most().filter(|a| a.most > 0);
            prop_assert_eq!(most.map(|a| a.most), asked.values().max().copied());
            let all: u32 = asked.values().sum();
            prop_assert_eq!(most.map_or(0, |a| a.all), u64::from(all));
            if let Some(a) = most {
                let of = family[&t.domain(a.root).unwrap()];
                prop_assert_eq!(asked[&of], a.most, "the root it names");
            }
            prop_assert_eq!(t.check(), Ok(()), "after {:?}", op);
        }
    }
}

/// CPU time ended children used leaves the limits from their parent up, and
/// what each ancestor may use itself stays as it was; a child that ended a
/// slice past its limit takes no more than its parent has left.
#[test]
fn spent_cpu_time_leaves_every_limit_above() {
    let mut t = Tree::new();
    t.add_root(1, spec(timed(64 * MIB, 1000, 8)), 0).unwrap();
    t.add_child(2, 1, spec(timed(8 * MIB, 500, 4)), Actor::Host, &none)
        .unwrap();
    t.add_child(3, 2, spec(timed(MIB, 300, 0)), Actor::Host, &none)
        .unwrap();
    t.end(3, 0, &mut || unreachable!()).unwrap();
    t.spend(2, false, 120);
    let cpu = |t: &Tree, id| {
        (
            t.get(id).unwrap().limits().cpu_ns,
            t.own(id).unwrap().cpu_ns,
        )
    };
    assert_eq!((cpu(&t, 1), cpu(&t, 2)), ((880, 500), (380, 380)));
    t.spend(2, false, 400);
    assert_eq!((cpu(&t, 1), cpu(&t, 2)), ((500, 500), (0, 0)));
    assert_eq!(t.check(), Ok(()));
}

/// A child placed while avoiding a number never takes it, whatever the
/// domain's counter says (a copy placed under another parent, design D22).
#[test]
fn a_child_avoids_the_number_it_is_told() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(MIB, 4)), 0).unwrap();
    let next = 2; // the root is 1
    t.add_child_unlike(
        5,
        1,
        spec(limits(MIB / 4, 0)),
        Actor::Host,
        &|_| Limits::ZERO,
        next,
    )
    .unwrap();
    assert_ne!(t.get(5).unwrap().pid(), next);
    t.add_child_unlike(
        6,
        1,
        spec(limits(MIB / 4, 0)),
        Actor::Host,
        &|_| Limits::ZERO,
        0,
    )
    .unwrap();
    assert_ne!(t.get(6).unwrap().pid(), t.get(5).unwrap().pid());
    t.check().unwrap();
}

mod accelerators;
mod budgets;
mod channels;
mod crews;
mod grants;
mod modules;
mod spending;
mod waiting;

/// A tree of random caps and policies: cell 1 a root, each other cell under
/// an earlier one, its cap in thousandths (`None`: none).
fn capped_tree(cells: &[(usize, Option<u32>, bool)]) -> Tree {
    let mut t = Tree::new();
    for (k, &(under, cap, promote)) in cells.iter().enumerate() {
        let id = k as u32 + 1;
        let above = t.get((under % k.max(1)) as u32 + 1);
        // A child's cap is within its parent's, its limits a part of them.
        let depth = above.map_or(0, |n| n.depth());
        let most = above.map_or(u32::MAX, |n| n.cpu_max());
        let parent = above.map(|n| n.id());
        let s = Spec {
            cpu_max: cap.map_or(most, |c| c.min(most)),
            on_parent_end: if promote {
                OnParentEnd::Promote
            } else {
                OnParentEnd::Cascade
            },
            ..spec(limits((1 << 40) >> (5 * depth), (1 << 16) >> (4 * depth)))
        };
        match parent {
            // One too deep to have a part of the limits is left out.
            Some(p) => drop(t.add_child(id, p, s, Actor::Host, &none)),
            None if k == 0 => drop(t.add_root(id, s, 0)),
            None => {}
        }
    }
    t.check().unwrap();
    t
}

proptest! {
    /// Over random trees and ends, the CPU caps of what is left of a capped
    /// subtree never add up to more than its cap.
    #[test]
    fn promotion_keeps_the_cap(
        cells in prop::collection::vec(
            (0usize..8, prop::option::weighted(0.5, 1u32..1000), prop::bool::weighted(0.7)), 1..20),
        ends in prop::collection::vec(0usize..20, 1..20),
    ) {
        let mut t = capped_tree(&cells);
        let capped: Vec<(u32, Vec<u32>)> = t
            .iter()
            .filter(|n| n.cpu_max() != u32::MAX)
            .map(|n| (n.cpu_max(), t.subtree(n.id()).unwrap()))
            .collect();
        let mut next = 100;
        for &e in &ends {
            let ids: Vec<u32> = t.iter().map(|n| n.id()).collect();
            let Some(&id) = ids.get(e % ids.len().max(1)) else { break };
            t.end(id, 0, &mut || { next += 1; next }).unwrap();
            prop_assert_eq!(t.check(), Ok(()));
            for (cap, sub) in &capped {
                // The cells left with none of the subtree above them.
                let tops = sub.iter().filter_map(|&c| t.get(c)).filter(|n| !sub.contains(&n.parent()));
                let sum: u64 = tops.map(|n| u64::from(n.cpu_max())).sum();
                prop_assert!(sum <= u64::from(*cap), "{} left of {}", sum, cap);
            }
        }
    }
}

/// Spec `cell-hierarchy`, "Promotion stays within CPU caps and sets": a
/// cell's request out of a cap or a set is refused, the host's is not, and
/// at a parent's end the cell goes under the ancestor that has it, keeping
/// its domain, number and reservation.
#[test]
fn cells_kept_stay_under_a_cap_or_set() {
    for (cpu_max, cpus) in [(500, 0), (u32::MAX, 0b1100)] {
        let mut t = Tree::new();
        let root = Spec {
            cpu_max,
            cpus,
            ..spec(limits(64 * MIB, 8))
        };
        t.add_root(1, root, 0).unwrap();
        let below = Spec {
            cpu_max,
            ..spec(limits(32 * MIB, 4))
        };
        t.add_child(2, 1, below, Actor::Host, &none).unwrap();
        let keep = Spec {
            on_parent_end: OnParentEnd::Promote,
            cpu_max,
            ..spec(limits(8 * MIB, 0))
        };
        t.add_child(3, 2, keep, Actor::Host, &none).unwrap();
        let before = t.clone();
        assert_eq!(
            t.reparent(3, HOST, Actor::Cell(2), &none, 0, &mut fresh()),
            Err(Error::Denied)
        );
        assert_eq!(t, before);
        let pid = t.get(3).unwrap().pid();
        let ended = t.end(2, 0, &mut fresh()).unwrap();
        assert_eq!((ended.promoted, ended.unfit), (vec![3], vec![]));
        let n = t.get(3).unwrap();
        assert_eq!((n.parent(), n.pid(), n.depth()), (1, pid, 2));
        assert_eq!((n.domain(), n.cpu_max()), (1, cpu_max));
        let r = t.reserved(1).unwrap();
        assert_eq!((r.memory, r.cells), (8 * MIB, 1));
        assert_eq!(t.get(1).unwrap().limits().memory, 64 * MIB);
        t.check().unwrap();
        t.reparent(3, HOST, Actor::Host, &none, 0, &mut fresh())
            .expect("the host is bound by none of it");
    }
}

/// The parts of a cap that ends: even and fixed, ending those who would
/// get nothing.
#[test]
fn a_cap_that_ends_is_split() {
    let tree = |cap, k: u32| {
        let mut t = Tree::new();
        let root = Spec {
            cpu_max: cap,
            ..spec(limits(64 * MIB, 8))
        };
        t.add_root(1, root, 0).unwrap();
        for id in 2..2 + k {
            let keep = Spec {
                on_parent_end: OnParentEnd::Promote,
                cpu_max: cap,
                ..spec(limits(MIB, 0))
            };
            t.add_child(id, 1, keep, Actor::Host, &none).unwrap();
        }
        let ended = t.end(1, 0, &mut fresh()).unwrap();
        t.check().unwrap();
        (t, ended)
    };
    let (t, _) = tree(500, 2);
    let caps: Vec<_> = t.iter().map(|n| (n.is_root(), n.cpu_max())).collect();
    assert_eq!(caps, [(true, 250); 2]);
    let (t, ended) = tree(2, 3);
    assert!(t.is_empty() && ended.promoted.is_empty());
    assert_eq!((ended.unfit.len(), ended.gone.len()), (3, 3));
}

/// The roots' weights by identifier.
fn root_weights(t: &Tree) -> Vec<(u32, u16)> {
    let roots = t.iter().filter(|n| n.is_root());
    roots.map(|n| (n.id(), n.weight())).collect()
}

proptest! {
    /// Over random trees, the roots' weights never add up to more after a
    /// promotion or an end, and once every promoted cell ended while its
    /// lender lives, each root has the weight it began with.
    #[test]
    fn promotion_splits_the_weight(
        roots in prop::collection::vec(1u16..=10_000, 1..4),
        cells in prop::collection::vec((0usize..16, 1u16..=10_000, any::<bool>()), 1..16),
        promoted in prop::collection::vec((0usize..16, any::<bool>()), 1..16),
        ends in prop::collection::vec(0usize..16, 16),
    ) {
        let mut t = Tree::new();
        let count = roots.len() as u32;
        for (k, &weight) in roots.iter().enumerate() {
            let s = Spec { weight, ..spec(limits(1 << 40, 1 << 16)) };
            t.add_root(k as u32 + 1, s, 0).unwrap();
        }
        for (k, &(under, weight, promote)) in cells.iter().enumerate() {
            let ids: Vec<&Node> = t.iter().collect();
            let above = ids[under % ids.len()];
            let (parent, depth) = (above.id(), above.depth());
            let on_parent_end = if promote { OnParentEnd::Promote } else { OnParentEnd::Cascade };
            let l = limits((1 << 40) >> (5 * depth), (1 << 16) >> (4 * depth));
            let s = Spec { weight, on_parent_end, ..spec(l) };
            let _ = t.add_child(100 + k as u32, parent, s, Actor::Host, &none);
        }
        let began = root_weights(&t);
        let sum = |t: &Tree| root_weights(t).iter().map(|w| u64::from(w.1)).sum::<u64>();
        let mut next = 1000;
        let mut fresh = || { next += 1; next };
        for &(i, resumed) in &promoted {
            let inner: Vec<u32> = t.iter().filter(|n| !n.is_root()).map(|n| n.id()).collect();
            let Some(&id) = inner.get(i % inner.len().max(1)) else { break };
            let (root, before) = (t.root_of(id).unwrap(), sum(&t));
            match t.reparent(id, HOST, Actor::Cell(root), &none, 0, &mut fresh) {
                Ok(()) | Err(Error::Budget) => {}
                Err(e) => prop_assert!(false, "{:?}", e),
            }
            prop_assert_eq!(sum(&t), before);
            if resumed && t.get(id).unwrap().is_root() {
                t.rekey(id, 10_000 + id).unwrap();
            }
            prop_assert_eq!(t.check(), Ok(()));
        }
        for i in ends.into_iter().cycle() {
            let ids: Vec<u32> = t
                .iter()
                .filter(|n| n.is_root() && n.id() > count)
                .map(|n| n.id())
                .collect();
            let Some(&id) = ids.get(i % ids.len().max(1)) else { break };
            let before = sum(&t);
            t.end(id, 0, &mut fresh).unwrap();
            prop_assert_eq!(sum(&t), before);
            prop_assert_eq!(t.check(), Ok(()));
        }
        prop_assert_eq!(root_weights(&t), began);
    }
}

/// A cell that promotes one copy keeps half its weight; a chain of
/// promotions comes back link by link, and what a dead lender lent is
/// lost.
#[test]
fn weight_comes_back_to_a_living_lender() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(64 * MIB, 16)), 0).unwrap();
    let weights = |t: &Tree| -> Vec<u16> { root_weights(t).iter().map(|w| w.1).collect() };
    for (id, by) in [(2, 1), (3, 2)] {
        let l = limits((64 * MIB) >> (2 * by), 16 >> (2 * by));
        // A child has its parent's weight.
        let s = Spec {
            weight: t.get(by).unwrap().weight(),
            ..spec(l)
        };
        t.add_child(id, by, s, Actor::Host, &none).unwrap();
        t.reparent(id, HOST, Actor::Cell(by), &none, 0, &mut fresh())
            .unwrap();
    }
    assert_eq!(weights(&t), [50, 25, 25]);
    let mut orphan = t.clone();
    t.end(2, 0, &mut fresh()).unwrap();
    assert_eq!(weights(&t), [75, 25]);
    t.end(3, 0, &mut fresh()).unwrap();
    assert_eq!(weights(&t), [100]);
    orphan.end(1, 0, &mut fresh()).unwrap();
    orphan.end(3, 0, &mut fresh()).unwrap();
    assert_eq!(weights(&orphan), [50], "its lender's lender ended");
}

/// A program that hands over to a successor and exits, a hundred times:
/// each successor has the whole weight, which nobody else used. Several
/// share it by the parts they had, whatever the ended root's own was.
#[test]
fn successors_of_a_root_share_all_of_its_weight() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(1 << 40, 1 << 16)), 0).unwrap();
    let mut fresh = fresh();
    let successor = |weight, limits| Spec {
        weight,
        on_parent_end: OnParentEnd::Promote,
        ..spec(limits)
    };
    for id in 1..=100 {
        let l = limits((1 << 40) - u64::from(id) * MIB, (1 << 16) - 2 * id);
        t.add_child(id + 1, id, successor(100, l), Actor::Host, &none)
            .unwrap();
        t.end(id, 0, &mut fresh).unwrap();
        assert_eq!(root_weights(&t), [(id + 1, 100)]);
    }
    for (id, weight) in [(200, 100), (201, 300)] {
        let s = successor(weight, limits(MIB, 0));
        t.add_child(id, 101, s, Actor::Host, &none).unwrap();
    }
    t.end(101, 0, &mut fresh).unwrap();
    assert_eq!(root_weights(&t), [(200, 25), (201, 75)]);
}

/// Under a walk's top, the top included, nothing is added, moved in or
/// out, or given new limits, egress or CPU set (design D1 of
/// `tree-in-parts`), whoever asks; outside it all goes on, and once the
/// walk clears its top all is allowed again.
#[test]
fn closing_refuses_what_would_change_the_subtree() {
    let mut t = Tree::new();
    let mut f = fresh();
    let child = |t: &mut Tree, id, parent, l| t.add_child(id, parent, spec(l), Actor::Host, &none);
    t.add_root(1, spec(limits(64 * MIB, 16)), 0).unwrap();
    child(&mut t, 2, 1, limits(16 * MIB, 4)).unwrap();
    child(&mut t, 3, 2, limits(4 * MIB, 1)).unwrap();
    child(&mut t, 4, 1, limits(4 * MIB, 1)).unwrap();
    t.add_root(7, spec(limits(4 * MIB, 0)), 0).unwrap();
    t.add_root(8, spec(limits(128 * MIB, 32)), 0).unwrap();
    assert_eq!(t.closing_top(3), None);
    t.seal(2).unwrap();
    t.seal(7).unwrap();
    assert_eq!(t.closing_top(3), Some(2));
    assert_eq!((t.closing_top(1), t.closing_top(4)), (None, None));
    let before = t.clone();
    let small = || spec(limits(MIB, 0));
    for (parent, by) in [(3, Actor::Cell(3)), (3, Actor::Host), (2, Actor::Cell(1))] {
        assert_eq!(
            t.add_child(10, parent, small(), by, &none),
            Err(Error::Closing)
        );
        assert_eq!(t.add_module(10, parent, small(), by), Err(Error::Closing));
    }
    assert_eq!(
        t.add_copies(3, &[11], &none, &mut |_, _, _| ()),
        Err(Error::Closing)
    );
    for (id, to) in [(3, 4), (4, 3), (2, 4), (3, HOST), (4, 2)] {
        assert_eq!(
            t.reparent(id, to, Actor::Host, &none, 0, &mut f),
            Err(Error::Closing),
            "{id} to {to}"
        );
    }
    assert_eq!(
        t.set_limits(3, limits(2 * MIB, 0), Actor::Host, &none),
        Err(Error::Closing)
    );
    assert_eq!(
        t.set_egress(3, Egress::None, Egress::None, Actor::Cell(2)),
        Err(Error::Closing)
    );
    assert_eq!(t.set_cpus(7, 0b10), Err(Error::Closing));
    assert_eq!(t.rekey(3, 60), None, "no resume inside");
    // Nor does a cell move with a walk's top below it.
    assert_eq!(
        t.reparent(1, 8, Actor::Host, &none, 0, &mut f),
        Err(Error::Closing)
    );
    assert_eq!(t, before, "refusals change nothing");
    // A walk inside keeps the outermost top.
    t.seal(3).unwrap();
    assert_eq!(t.closing_top(3), Some(2));
    t.clear(3).unwrap();
    // Outside the subtree, and above its top, all goes on.
    child(&mut t, 12, 4, limits(MIB, 0)).unwrap();
    child(&mut t, 13, 1, limits(MIB, 0)).unwrap();
    t.check().unwrap();
    // The mark needs the seal; `pending` is a seal of its own.
    assert_eq!(t.mark(4), Err(Error::Invalid));
    t.mark(2).unwrap();
    assert!(t.get(2).unwrap().is_closing());
    t.pend(4).unwrap();
    assert_eq!(t.closing_top(12), Some(4));
    assert_eq!(child(&mut t, 14, 4, limits(MIB, 0)), Err(Error::Closing));
    t.check().unwrap();
    for id in [2, 4, 7] {
        t.clear(id).unwrap();
    }
    assert!(!t.get(2).unwrap().is_sealed() && !t.get(2).unwrap().is_closing());
    child(&mut t, 10, 3, limits(MIB, 0)).unwrap();
    t.reparent(12, 2, Actor::Host, &none, 0, &mut f).unwrap();
    t.set_cpus(7, 0b10).unwrap();
    t.check().unwrap();
}

/// A cell that ends under a walk's top leaves a dead node: its children
/// stay under it and its charges on its parent, and its policy for its
/// children waits for the walk, whose end of the node applies it (design
/// D1 of `tree-in-parts`).
#[test]
fn closing_end_keeps_a_dead_node() {
    let mut t = Tree::new();
    let mut f = fresh();
    let child = |t: &mut Tree, id, parent, l| t.add_child(id, parent, spec(l), Actor::Host, &none);
    t.add_root(1, spec(limits(64 * MIB, 16)), 0).unwrap();
    child(&mut t, 2, 1, limits(32 * MIB, 8)).unwrap();
    child(&mut t, 3, 2, limits(16 * MIB, 4)).unwrap();
    let keep = Spec {
        on_parent_end: OnParentEnd::Promote,
        ..spec(limits(4 * MIB, 0))
    };
    t.add_child(5, 3, keep, Actor::Host, &none).unwrap();
    child(&mut t, 6, 3, limits(4 * MIB, 0)).unwrap();
    t.seal(2).unwrap();
    let before = t.clone();
    assert_eq!(
        t.end(1, 0, &mut f),
        Err(Error::Closing),
        "a walk below ends first"
    );
    assert_eq!(t, before);
    let free = t.free_budget(2, Limits::ZERO);
    assert_eq!(t.end(3, 0, &mut f), Ok(Ended::default()));
    let n = t.get(3).unwrap();
    assert!(n.is_dead() && n.parent() == 2);
    assert_eq!(t.children(3).count(), 2, "its children stay under it");
    assert_eq!(t.get(5).unwrap().parent(), 3, "not promoted yet");
    assert_eq!(t.free_budget(2, Limits::ZERO), free, "its charges stay");
    t.check().unwrap();
    // A child ending under it is dead too; the top as well.
    assert_eq!(t.end(6, 0, &mut f), Ok(Ended::default()));
    assert_eq!(t.end(2, 0, &mut f), Ok(Ended::default()));
    assert!(t.get(6).unwrap().is_dead() && t.get(2).unwrap().is_dead());
    t.check().unwrap();
    // The walk's end of a dead node applies its policies.
    assert_eq!(t.end(6, 0, &mut f).unwrap(), Ended::default());
    let ended = t.end(3, 0, &mut f).unwrap();
    assert_eq!(ended.promoted, [5]);
    assert!(t.get(3).is_none() && t.get(6).is_none());
    t.check().unwrap();
    // Its top's end removes it with the last seal.
    t.end(2, 0, &mut f).unwrap();
    assert!(t.get(2).is_none());
    child(&mut t, 20, 1, limits(MIB, 0)).unwrap();
    t.check().unwrap();
}
