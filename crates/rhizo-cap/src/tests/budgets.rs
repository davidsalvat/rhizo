//! Network budgets and deadlines in the tree (design D1 and D3 of
//! `add-budgets-v2`).

use super::*;

const NET: NetBudget = NetBudget {
    bps: 1 << 20,
    conns: 8,
};

fn net(bps: u64, conns: u32) -> Option<NetBudget> {
    Some(NetBudget { bps, conns })
}

/// A root 1 with a budget of `NET`, child 2 under it and grandchild 3
/// under that, none with a budget of its own.
fn family() -> Tree {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(64 * MIB, 16)), 0).unwrap();
    t.add_child(2, 1, spec(limits(16 * MIB, 4)), Actor::Host, &none)
        .unwrap();
    t.add_child(3, 2, spec(limits(4 * MIB, 0)), Actor::Host, &none)
        .unwrap();
    t.set_net(1, Some(NET)).unwrap();
    t.check().unwrap();
    t
}

#[test]
fn cells_without_a_budget_charge_their_owner() {
    let t = family();
    assert_eq!(
        (t.owner(1), t.owner(2), t.owner(3)),
        (Some(1), Some(1), Some(1))
    );
    assert_eq!(t.own_net(1), Some(NET));
    let mut lone = Tree::new();
    lone.add_root(9, Spec::default(), 0).unwrap();
    assert_eq!(lone.owner(9), None, "no owner: unlimited on the card");
}

#[test]
fn a_budget_is_carved_from_the_owner_above() {
    let mut t = family();
    t.set_net(3, net(256 << 10, 2)).unwrap();
    assert_eq!(t.owner(3), Some(3));
    assert_eq!(t.owner(2), Some(1));
    assert_eq!(t.own_net(1), net(768 << 10, 6));
    // More than is left of the owner's is refused, and changes nothing.
    let before = t.clone();
    assert_eq!(t.set_net(2, net(1 << 20, 1)), Err(Error::Budget));
    assert_eq!(t, before);
    // Given back when it goes, as when its cell ends.
    t.set_net(3, None).unwrap();
    assert_eq!(t.own_net(1), Some(NET));
    t.set_net(3, net(256 << 10, 2)).unwrap();
    t.end(3, 0, &mut fresh()).unwrap();
    assert_eq!(t.own_net(1), Some(NET));
    t.check().unwrap();
}

#[test]
fn a_budget_between_takes_over_the_carvings_below_it() {
    let mut t = family();
    t.set_net(3, net(256 << 10, 2)).unwrap();
    // Cell 2 must hold what 3 carved, which now comes from it.
    assert_eq!(t.set_net(2, net(128 << 10, 8)), Err(Error::Budget));
    t.set_net(2, net(512 << 10, 4)).unwrap();
    assert_eq!(t.own_net(2), net(256 << 10, 2));
    assert_eq!(t.own_net(1), net(512 << 10, 4));
    // Removed again, 3's carving goes back to 1.
    t.set_net(2, None).unwrap();
    assert_eq!(t.own_net(1), net(768 << 10, 6));
    t.check().unwrap();
}

#[test]
fn an_unlimited_budget_of_its_own_is_none() {
    let mut t = family();
    t.set_net(1, Some(NetBudget::UNLIMITED)).unwrap();
    assert_eq!(t.net(1), None);
    assert_eq!(t.owner(3), None);
    t.check().unwrap();
}

#[test]
fn moves_and_copies_fit_the_owner() {
    let mut t = family();
    t.add_root(10, spec(limits(64 * MIB, 8)), 0).unwrap();
    t.set_net(10, net(64 << 10, 1)).unwrap();
    t.set_net(3, net(256 << 10, 2)).unwrap();
    // Cell 2's subtree takes 256 KiB/s: more than 10 holds.
    let before = t.clone();
    let moved = t.reparent(2, 10, Actor::Host, &none, 0, &mut fresh());
    assert_eq!(moved, Err(Error::Budget));
    assert_eq!(t, before);
    // Four copies of 3 take 1 MiB/s of its owner, 1: with 3 itself, more
    // than its 1 MiB/s (its limits have room for them).
    t.reparent(3, 1, Actor::Host, &none, 0, &mut fresh())
        .unwrap();
    assert_eq!(
        t.add_copies(3, &[20, 21, 22, 23], &none, &mut |_, _, _| {}),
        Err(Error::Budget)
    );
    t.add_copies(3, &[20, 21], &none, &mut |_, _, _| {})
        .unwrap();
    assert_eq!(t.net(21), net(256 << 10, 2));
    assert_eq!(t.own_net(1), net(256 << 10, 2));
    t.check().unwrap();
}

#[test]
fn a_promotion_creates_no_budget() {
    let mut t = family();
    t.set_net(3, net(256 << 10, 2)).unwrap();
    // Cell 2, which shares 1's budget, made a root at cell 1's request:
    // it keeps what was carved below it, and 1 loses that for good.
    t.reparent(2, HOST, Actor::Cell(1), &none, 0, &mut fresh())
        .unwrap();
    assert_eq!(t.net(2), net(256 << 10, 2));
    assert_eq!(t.own_net(2), net(0, 0));
    assert_eq!(t.net(1), net(768 << 10, 6));
    assert_eq!(t.own_net(1), net(768 << 10, 6));
    t.check().unwrap();
}

#[test]
fn a_promotion_when_the_parent_ends_creates_no_budget() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(64 * MIB, 8)), 0).unwrap();
    t.add_child(2, 1, spec(limits(16 * MIB, 4)), Actor::Host, &none)
        .unwrap();
    let promote = Spec {
        on_parent_end: OnParentEnd::Promote,
        ..spec(limits(4 * MIB, 0))
    };
    t.add_child(3, 2, promote, Actor::Host, &none).unwrap();
    t.set_net(1, Some(NET)).unwrap();
    t.set_net(2, net(512 << 10, 4)).unwrap();
    t.set_net(3, net(128 << 10, 1)).unwrap();
    t.end(2, 0, &mut fresh()).unwrap();
    assert!(t.get(3).unwrap().is_root());
    assert_eq!(t.net(3), net(128 << 10, 1));
    assert_eq!(t.net(1), net(896 << 10, 7), "1 lost what 3 kept");
    t.check().unwrap();
}

/// What went to another domain is known by the one it left, once: also when
/// the end that promoted it closed that domain.
#[test]
fn a_change_says_which_domain_cells_left() {
    let mut t = family();
    assert_eq!(t.take_left(), None, "cells came");
    t.reparent(2, HOST, Actor::Host, &none, 0, &mut fresh())
        .unwrap();
    assert_eq!((t.take_left(), t.take_left()), (Some(1), None));
    let mut t = Tree::new();
    t.add_root(1, spec(limits(64 * MIB, 8)), 0).unwrap();
    let promote = Spec {
        on_parent_end: OnParentEnd::Promote,
        ..spec(limits(4 * MIB, 0))
    };
    for (id, spec) in [
        (2, promote.clone()),
        (3, spec(limits(MIB, 0))),
        (4, promote),
    ] {
        t.add_child(id, 1, spec, Actor::Host, &none).unwrap();
    }
    t.end(3, 0, &mut fresh()).unwrap();
    assert_eq!(t.take_left(), None, "an end is no move");
    t.end(1, 0, &mut fresh()).unwrap();
    assert_eq!(t.take_left(), Some(1));
}

#[test]
fn extras_follow_their_cells() {
    let mut t = family();
    t.set_net(2, net(1 << 10, 1)).unwrap();
    t.set_deadline(2, Some((5, OnDeadline::Kill)), 100, true)
        .unwrap();
    t.rekey(2, 40);
    assert_eq!(t.net(40), net(1 << 10, 1));
    assert_eq!(t.deadline(40, 100), Some((5, OnDeadline::Kill)));
    assert_eq!(t.net(2), None);
    t.end(40, 0, &mut fresh()).unwrap();
    assert_eq!((t.net(40), t.deadline(40, 0)), (None, None));
    t.check().unwrap();
}

#[test]
fn a_deadline_counts_live_time_only() {
    let mut t = family();
    t.set_deadline(2, Some((300, OnDeadline::Suspend)), 1_000, true)
        .unwrap();
    assert_eq!(t.next_deadline(), Some(1_300));
    t.pause(2, 1_100); // suspended with 200 left
    assert_eq!(t.next_deadline(), None);
    assert_eq!(t.deadline(2, 99_999), Some((200, OnDeadline::Suspend)));
    assert_eq!(t.take_expired(99_999), Ok(Vec::new()));
    t.resume(2, 50_000);
    assert_eq!(t.next_deadline(), Some(50_200));
    // A deadline set while suspended stays stopped.
    t.set_deadline(3, Some((7, OnDeadline::Kill)), 0, false)
        .unwrap();
    assert_eq!(t.deadline(3, 1 << 40), Some((7, OnDeadline::Kill)));
}

#[test]
fn expired_deadlines_are_taken_outermost_first() {
    let mut t = family();
    t.add_root(10, Spec::default(), 0).unwrap();
    t.set_deadline(3, Some((10, OnDeadline::Kill)), 0, true)
        .unwrap();
    t.set_deadline(2, Some((20, OnDeadline::Suspend)), 0, true)
        .unwrap();
    t.set_deadline(10, Some((20, OnDeadline::Kill)), 0, true)
        .unwrap();
    t.set_deadline(1, Some((99, OnDeadline::Kill)), 0, true)
        .unwrap();
    assert_eq!(t.take_expired(9), Ok(Vec::new()));
    assert_eq!(t.take_expired(10), Ok(vec![(3, OnDeadline::Kill)]));
    t.set_deadline(3, Some((5, OnDeadline::Kill)), 10, true)
        .unwrap();
    // 2 and 10 are due, and 3 inside 2: 2's action reaches it, and it
    // keeps its own deadline.
    assert_eq!(
        t.take_expired(20),
        Ok(vec![(10, OnDeadline::Kill), (2, OnDeadline::Suspend)])
    );
    assert_eq!(t.deadline(2, 20), None);
    assert_eq!(t.deadline(3, 20), Some((0, OnDeadline::Kill)));
    assert_eq!(t.next_deadline(), Some(15));
    t.check().unwrap();
}

#[test]
fn copies_keep_the_deadline_and_children_start_without() {
    let mut t = family();
    t.set_deadline(3, Some((10, OnDeadline::Suspend)), 0, false)
        .unwrap();
    t.add_copies(3, &[30], &none, &mut |_, _, _| {}).unwrap();
    assert_eq!(t.deadline(30, 0), Some((10, OnDeadline::Suspend)));
    t.set_deadline(2, Some((10, OnDeadline::Kill)), 0, true)
        .unwrap();
    t.add_child(31, 2, spec(limits(MIB, 0)), Actor::Host, &none)
        .unwrap();
    assert_eq!(t.deadline(31, 0), None);
    t.check().unwrap();
}

/// A scoped client may not widen a budget: a higher rate or more
/// connections than the cell charges now (its owner's, without its own).
#[test]
fn a_wider_rate_or_more_connections_widen() {
    let mut t = family();
    t.set_net(2, net(1 << 19, 4)).unwrap();
    assert!(t.narrows(2, Some(net(1 << 18, 4)), None, 0));
    assert!(!t.narrows(2, Some(net((1 << 19) + 1, 4)), None, 0), "rate");
    assert!(!t.narrows(2, Some(net(1 << 19, 5)), None, 0), "connections");
    assert!(!t.narrows(2, Some(net(u64::MAX, 4)), None, 0), "no rate");
    // Without its own, it charges its owner's.
    assert!(t.narrows(3, Some(net(1 << 19, 4)), None, 0));
    assert!(!t.narrows(3, Some(net(1 << 20, 4)), None, 0));
    // Unlimited on the card: any budget narrows.
    let mut lone = Tree::new();
    lone.add_root(9, Spec::default(), 0).unwrap();
    assert!(lone.narrows(9, Some(net(u64::MAX - 1, u32::MAX)), None, 0));
}

/// Removing a cell's own budget widens it to its owner's (or to none);
/// removing what it does not have changes nothing.
#[test]
fn removing_a_budget_widens() {
    let t = family();
    assert!(!t.narrows(1, Some(None), None, 0));
    assert!(!t.narrows(1, Some(Some(NetBudget::UNLIMITED)), None, 0));
    assert!(t.narrows(2, Some(None), None, 0), "it has none of its own");
}

/// A later deadline widens; an earlier one, or a first one, narrows.
#[test]
fn a_later_deadline_widens() {
    let mut t = family();
    assert!(t.narrows(2, None, Some(Some((50, OnDeadline::Suspend))), 0));
    t.set_deadline(2, Some((100, OnDeadline::Suspend)), 0, true)
        .unwrap();
    assert!(t.narrows(2, None, Some(Some((60, OnDeadline::Suspend))), 40));
    assert!(!t.narrows(2, None, Some(Some((61, OnDeadline::Suspend))), 40));
    t.pause(2, 40);
    assert!(
        !t.narrows(2, None, Some(Some((61, OnDeadline::Suspend))), 90),
        "time left"
    );
}

/// Removing a deadline widens.
#[test]
fn removing_a_deadline_widens() {
    let mut t = family();
    assert!(t.narrows(2, None, Some(None), 0), "it has none");
    t.set_deadline(2, Some((100, OnDeadline::Kill)), 0, true)
        .unwrap();
    assert!(!t.narrows(2, None, Some(None), 0));
}

/// Trading `kill` for `suspend` keeps the cells: it widens.
#[test]
fn suspend_instead_of_kill_widens() {
    let mut t = family();
    t.set_deadline(2, Some((100, OnDeadline::Kill)), 0, true)
        .unwrap();
    assert!(!t.narrows(2, None, Some(Some((10, OnDeadline::Suspend))), 0));
    t.set_deadline(2, Some((100, OnDeadline::Suspend)), 0, true)
        .unwrap();
    assert!(t.narrows(2, None, Some(Some((100, OnDeadline::Kill))), 0));
}

/// A cell promoted at a cell's request or at its parent's end keeps the
/// least time left among its deadline and its former ancestors', with that
/// one's action; one the host promotes keeps its own alone.
#[test]
fn promotion_keeps_the_deadline() {
    let tree = || {
        let mut t = family();
        t.set_deadline(1, Some((300, OnDeadline::Kill)), 1_000, true)
            .unwrap();
        t.set_deadline(2, Some((900, OnDeadline::Suspend)), 1_000, true)
            .unwrap();
        t
    };
    let promote = |t: &mut Tree, by| {
        t.reparent(3, HOST, by, &none, 1_100, &mut fresh()).unwrap();
        t.check().unwrap();
        t.deadline(3, 1_100)
    };
    let mut t = tree();
    let root = Actor::Cell(1);
    assert_eq!(promote(&mut t, root), Some((200, OnDeadline::Kill)));
    assert_eq!(t.next_deadline(), Some(1_300), "it runs");
    // Its own, stopped, is less and stays stopped.
    let mut t = tree();
    t.set_deadline(3, Some((50, OnDeadline::Suspend)), 0, false)
        .unwrap();
    assert_eq!(promote(&mut t, root), Some((50, OnDeadline::Suspend)));
    assert_eq!(t.deadline(3, 9_999), Some((50, OnDeadline::Suspend)));
    // An ancestor's stopped clock counts by the time it has left.
    let mut t = tree();
    t.pause(1, 1_050);
    assert_eq!(promote(&mut t, root), Some((250, OnDeadline::Kill)));
    let mut t = tree();
    assert_eq!(promote(&mut t, Actor::Host), None);
    // At the end of its parent, whose own deadline counts too.
    let mut t = tree();
    t.set_deadline(2, Some((100, OnDeadline::Suspend)), 1_000, true)
        .unwrap();
    t.set_on_parent_end(3, OnParentEnd::Promote, Actor::Host)
        .unwrap();
    assert_eq!(t.end(2, 1_060, &mut fresh()).unwrap().promoted, [3]);
    assert_eq!(t.deadline(3, 1_060), Some((40, OnDeadline::Suspend)));
    t.check().unwrap();
}
