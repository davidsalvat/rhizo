//! The grant table: rights, derivation, transfer, revocation, control
//! flowing down and the exposure check (design D8, D9).

use super::{MIB, limits, rule, spec};
use crate::grants::oracle;
use crate::limits::{CHAIN_MAX, CHANNELS_MAX, HANDLES_MAX, RULES_MAX};
use crate::tree::After;
use crate::*;
use proptest::prelude::*;

fn no_use(_: u32) -> AccelBudget {
    AccelBudget::ZERO
}

fn none(_: u32) -> Limits {
    Limits::ZERO
}

fn ask(rights: Rights, holder: u32) -> Ask {
    Ask {
        rights,
        holder,
        ..Ask::default()
    }
}

/// A child of `parent` with egress `egress` and ceiling `ceiling`, and a
/// sixteenth of its parent's budget.
fn child(t: &mut Tree, id: u32, parent: u32, egress: Egress, ceiling: Egress) {
    let own = t.own(parent).unwrap();
    let s = Spec {
        egress,
        ceiling: Some(ceiling),
        ..spec(limits(own.memory / 16, (own.cells - 1) / 16))
    };
    t.add_child(id, parent, s, Actor::Host, &none).unwrap();
}

/// A root 1 with egress `full` and room for children.
fn root() -> Tree {
    let mut t = Tree::new();
    let s = Spec {
        egress: Egress::Full,
        ..spec(limits(1024 * MIB, 1024))
    };
    t.add_root(1, s, 0).unwrap();
    t
}

/// Every grant number `gone` is told.
fn collect(out: &mut Vec<u32>) -> impl FnMut(u32, &Grant) + '_ {
    move |id, _| out.push(id)
}

/// Spec `cell-hierarchy`, "Asking for more": no derivation yields a right
/// its source lacks.
#[test]
fn attenuation_never_adds_rights() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 1, Egress::None, Egress::None);
    let ch = Channels::new();
    let mut g = Grants::new();
    let observe = g
        .grant(
            &t,
            &ch,
            Actor::Cell(1),
            Object::Cell(3),
            ask(Rights::OBSERVE, 2),
        )
        .unwrap();
    let before = g.clone();
    assert_eq!(
        g.derive(&t, 2, observe, ask(Rights::CONTROL, 2), &no_use),
        Err(Error::Denied)
    );
    assert_eq!(
        g.derive(
            &t,
            2,
            observe,
            ask(Rights::OBSERVE | Rights::INPUT, 2),
            &no_use
        ),
        Err(Error::Denied)
    );
    assert_eq!(g, before, "refusals change nothing");
    let d = g
        .derive(&t, 2, observe, ask(Rights::OBSERVE, 2), &no_use)
        .unwrap();
    assert_eq!(g.get(d).unwrap().rights(), Rights::OBSERVE);
    assert_eq!(g.get(d).unwrap().parent(), Some(observe));
    assert_eq!(g.get(d).unwrap().grantor(), 2);
    // A right of another kind of object.
    assert_eq!(
        g.grant(&t, &ch, Actor::Host, Object::Cell(3), ask(Rights::SEND, 2)),
        Err(Error::Invalid)
    );
    g.check(&t, &ch).unwrap();
}

/// Spec `cell-hierarchy`, "Control handed to the controlled": a control
/// handle on a cell never reaches it or a descendant, whoever sends it.
#[test]
fn control_never_flows_up() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 2, Egress::None, Egress::None);
    let mut ch = Channels::new();
    let mut g = Grants::new();
    let control = g
        .grant(
            &t,
            &ch,
            Actor::Cell(1),
            Object::Cell(2),
            ask(Rights::CONTROL, 1),
        )
        .unwrap();
    for holder in [2, 3] {
        assert_eq!(
            g.derive(&t, 1, control, ask(Rights::CONTROL, holder), &no_use),
            Err(Error::Denied)
        );
        let host = ask(Rights::CONTROL, holder);
        assert_eq!(
            g.grant(&t, &ch, Actor::Host, Object::Cell(2), host),
            Err(Error::Denied)
        );
    }
    // Over a channel with the carry right: the send is refused.
    let c = ch.create(&t, Actor::Cell(1), &none).unwrap();
    let [e0, e1] = Channels::endpoints(c);
    let all = Rights::SEND | Rights::RECEIVE | Rights::CARRY;
    let mine = g
        .grant(&t, &ch, Actor::Cell(1), Object::Endpoint(e0), ask(all, 1))
        .unwrap();
    g.grant(&t, &ch, Actor::Cell(1), Object::Endpoint(e1), ask(all, 2))
        .unwrap();
    let before = g.clone();
    assert_eq!(
        g.transfer(&t, 1, control, mine, ask(Rights::CONTROL, 2), &no_use),
        Err(Error::Denied)
    );
    assert_eq!(g, before, "the child holds no new handle");
    // Observing it is not control.
    g.transfer(&t, 1, control, mine, ask(Rights::NONE, 2), &no_use)
        .unwrap();
    g.check(&t, &ch).unwrap();
}

/// Spec `cell-hierarchy`, "Revoked while passed on": A grants B a channel,
/// B passes it to C, and A's revocation takes both.
#[test]
fn revocation_takes_what_was_passed_on() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None); // B
    child(&mut t, 3, 1, Egress::None, Egress::None); // C
    let mut ch = Channels::new();
    let mut g = Grants::new();
    let a = Actor::Cell(1);
    let tool = ch.create(&t, a, &none).unwrap();
    let carry = ch.create(&t, a, &none).unwrap();
    let all = Rights::SEND | Rights::RECEIVE | Rights::CARRY;
    let [t0, _] = Channels::endpoints(tool);
    let [c0, c1] = Channels::endpoints(carry);
    let b = g
        .grant(&t, &ch, a, Object::Endpoint(t0), ask(all, 2))
        .unwrap();
    let bc = g
        .grant(&t, &ch, a, Object::Endpoint(c0), ask(all, 2))
        .unwrap();
    g.grant(&t, &ch, a, Object::Endpoint(c1), ask(all, 3))
        .unwrap();
    let c = g
        .transfer(
            &t,
            2,
            b,
            bc,
            ask(Rights::SEND | Rights::RECEIVE, 3),
            &no_use,
        )
        .unwrap();
    assert_eq!(g.get(c).unwrap().grantor(), 2, "B can revoke what it sent");
    // B lets its copy go: C's stays, still A's to revoke.
    g.unlink(2, b).unwrap();
    assert_eq!(g.get(c).unwrap().parent(), None);
    assert_eq!(g.get(c).unwrap().chain(), 1);
    let b2 = g
        .grant(&t, &ch, a, Object::Endpoint(t0), ask(all, 2))
        .unwrap();
    let c2 = g
        .transfer(&t, 2, b2, bc, ask(Rights::SEND, 3), &no_use)
        .unwrap();
    // Neither C nor a sibling may revoke A's grant; A takes the subtree.
    assert_eq!(
        g.revoke(&t, Actor::Cell(3), b2, &mut |_, _| {}),
        Err(Error::Denied)
    );
    let mut out = Vec::new();
    g.revoke(&t, Actor::Cell(1), b2, &mut collect(&mut out))
        .unwrap();
    out.sort_unstable();
    assert_eq!(out, [b2.min(c2), b2.max(c2)]);
    assert!(g.get(b2).is_none() && g.get(c2).is_none());
    assert!(g.get(c).is_some(), "the other grant stays");
    // Spec "Passed on, then closed": what B passed on and closed is still
    // A's to revoke.
    g.revoke(&t, Actor::Cell(1), c, &mut |_, _| {}).unwrap();
    assert!(g.get(c).is_none());
    g.check(&t, &ch).unwrap();
}

#[test]
fn revoke_derived_keeps_the_source() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 2, Egress::None, Egress::None);
    let ch = Channels::new();
    let mut g = Grants::new();
    let src = g
        .grant(
            &t,
            &ch,
            Actor::Host,
            Object::Cell(1),
            ask(Rights::OBSERVE, 2),
        )
        .unwrap();
    let d1 = g
        .derive(&t, 2, src, ask(Rights::OBSERVE, 3), &no_use)
        .unwrap();
    let d2 = g
        .derive(&t, 3, d1, ask(Rights::OBSERVE, 3), &no_use)
        .unwrap();
    assert_eq!(
        g.revoke_derived(3, src, &mut |_, _| {}),
        Err(Error::Denied),
        "not its holder"
    );
    let mut out = Vec::new();
    g.revoke_derived(2, src, &mut collect(&mut out)).unwrap();
    assert_eq!(out, [d2, d1], "post-order");
    assert!(g.get(src).is_some());
    // The host revokes what a cell granted, a cell not what the host did.
    assert_eq!(
        g.revoke(&t, Actor::Cell(2), src, &mut |_, _| {}),
        Err(Error::Denied)
    );
    g.revoke(&t, Actor::Host, src, &mut |_, _| {}).unwrap();
    assert_eq!(g.iter().count(), 0);
    g.check(&t, &ch).unwrap();
}

/// Revoking a grant passed on many times removes its whole subtree, in
/// post-order, and leaves the indices matching the table, whatever the
/// subtree's size; other grants stay.
#[test]
fn revoking_a_wide_subtree_keeps_the_indices() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 2, Egress::None, Egress::None);
    let ch = Channels::new();
    let mut g = Grants::new();
    let other = g
        .grant(
            &t,
            &ch,
            Actor::Host,
            Object::Cell(3),
            ask(Rights::OBSERVE, 2),
        )
        .unwrap();
    for n in [1, 7, 8, 9, 40] {
        let src = g
            .grant(
                &t,
                &ch,
                Actor::Host,
                Object::Cell(1),
                ask(Rights::OBSERVE, 2),
            )
            .unwrap();
        let mut made = Vec::new();
        for i in 0..n - 1 {
            let from = if i % 3 == 2 { made[i - 1] } else { src };
            let by = g.get(from).unwrap().holder();
            made.push(
                g.derive(&t, by, from, ask(Rights::OBSERVE, 3), &no_use)
                    .unwrap(),
            );
        }
        g.check(&t, &ch).unwrap();
        let mut out = Vec::new();
        g.revoke(&t, Actor::Host, src, &mut collect(&mut out))
            .unwrap();
        assert_eq!(out.len(), n, "the whole subtree");
        assert_eq!(out.last(), Some(&src), "post-order: the root last");
        assert_eq!(g.iter().map(|(id, _)| id).collect::<Vec<_>>(), [other]);
        assert_eq!(g.held_by(2).count(), 1, "only the other grant held");
        g.check(&t, &ch).unwrap();
    }
}

#[test]
fn bounds_of_handles_channels_and_chains() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    let mut ch = Channels::new();
    let mut g = Grants::new();
    let src = g
        .grant(
            &t,
            &ch,
            Actor::Host,
            Object::Cell(1),
            ask(Rights::OBSERVE, 2),
        )
        .unwrap();
    for _ in 1..HANDLES_MAX {
        g.derive(&t, 2, src, ask(Rights::OBSERVE, 2), &no_use)
            .unwrap();
    }
    assert_eq!(
        g.derive(&t, 2, src, ask(Rights::OBSERVE, 2), &no_use),
        Err(Error::TooManyHandles)
    );
    // Endpoints count apart, up to their own bound.
    let c = ch.create(&t, Actor::Host, &none).unwrap();
    let e = g
        .grant(
            &t,
            &ch,
            Actor::Host,
            Object::Endpoint(2 * c),
            ask(Rights::SEND, 2),
        )
        .unwrap();
    for _ in 1..CHANNELS_MAX {
        g.derive(&t, 2, e, ask(Rights::SEND, 2), &no_use).unwrap();
    }
    assert_eq!(
        g.derive(&t, 2, e, ask(Rights::SEND, 2), &no_use),
        Err(Error::TooManyHandles)
    );
    // Chains: each grant derived from the last, in a cell with room.
    child(&mut t, 3, 1, Egress::None, Egress::None);
    let mut last = g
        .grant(
            &t,
            &ch,
            Actor::Host,
            Object::Cell(1),
            ask(Rights::OBSERVE, 3),
        )
        .unwrap();
    for _ in 1..CHAIN_MAX {
        last = g
            .derive(&t, 3, last, ask(Rights::OBSERVE, 3), &no_use)
            .unwrap();
    }
    assert_eq!(u32::from(g.get(last).unwrap().chain()), CHAIN_MAX);
    assert_eq!(
        g.derive(&t, 3, last, ask(Rights::OBSERVE, 3), &no_use),
        Err(Error::TooDeep)
    );
    g.check(&t, &ch).unwrap();
}

#[test]
fn cells_grant_only_within_their_subtree() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 1, Egress::None, Egress::None);
    let mut ch = Channels::new();
    let mut g = Grants::new();
    let c = ch.create(&t, Actor::Cell(2), &none).unwrap();
    let [e0, _] = Channels::endpoints(c);
    let (o, s) = (Rights::OBSERVE, Rights::SEND);
    let cases = [
        (Actor::Cell(2), Object::Cell(3), o, 2),      // a sibling
        (Actor::Cell(2), Object::Cell(1), o, 2),      // its parent
        (Actor::Cell(2), Object::Cell(2), o, 2),      // itself
        (Actor::Cell(2), Object::Endpoint(e0), s, 3), // to a sibling
        (Actor::Cell(3), Object::Endpoint(e0), s, 3), // another's channel
    ];
    for (by, object, rights, holder) in cases {
        assert_eq!(
            g.grant(&t, &ch, by, object, ask(rights, holder)),
            Err(Error::Denied),
            "{by:?} {object:?} to {holder}"
        );
    }
    g.grant(
        &t,
        &ch,
        Actor::Cell(2),
        Object::Endpoint(e0),
        ask(Rights::SEND, 2),
    )
    .unwrap();
    g.check(&t, &ch).unwrap();
}

/// Spec `cell-hierarchy`, "No proxy to the internet": a channel between a
/// child with egress `none` and one with `full` is refused until the
/// first one's ceiling is raised.
#[test]
fn no_proxy_past_the_ceiling() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 1, Egress::Full, Egress::Full);
    let mut ch = Channels::new();
    let mut g = Grants::new();
    let c = ch.create(&t, Actor::Cell(1), &none).unwrap();
    let [e0, e1] = Channels::endpoints(c);
    let both = Rights::SEND | Rights::RECEIVE;
    let p = Actor::Cell(1);
    let to_none = g
        .grant(&t, &ch, p, Object::Endpoint(e0), ask(both, 2))
        .unwrap();
    let before = g.clone();
    assert_eq!(
        g.grant(&t, &ch, p, Object::Endpoint(e1), ask(both, 3)),
        Err(Error::Denied)
    );
    assert_eq!(g, before);
    // One way only, from the cell without egress: still a way out.
    assert_eq!(
        g.grant(&t, &ch, p, Object::Endpoint(e1), ask(Rights::RECEIVE, 3)),
        Err(Error::Denied)
    );
    // From the cell with egress to the one without: nothing leaves.
    g.revoke(&t, p, to_none, &mut |_, _| {}).unwrap();
    g.grant(&t, &ch, p, Object::Endpoint(e0), ask(Rights::RECEIVE, 2))
        .unwrap();
    g.grant(&t, &ch, p, Object::Endpoint(e1), ask(Rights::SEND, 3))
        .unwrap();
    g.check(&t, &ch).unwrap();
    // Both ways once the host raises the first child's ceiling.
    t.set_egress(2, Egress::None, Egress::Full, Actor::Host)
        .unwrap();
    g.grant(&t, &ch, p, Object::Endpoint(e0), ask(both, 2))
        .unwrap();
    g.grant(&t, &ch, p, Object::Endpoint(e1), ask(both, 3))
        .unwrap();
    g.check(&t, &ch).unwrap();
}

/// A cell in the middle does not make a proxy: data from a cell without
/// egress cannot reach one with egress through a cell with a wider
/// ceiling, nor through an observe handle or a shared accelerator.
#[test]
fn no_proxy_through_a_middle_cell() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 1, Egress::None, Egress::Full);
    child(&mut t, 4, 1, Egress::Full, Egress::Full);
    let ch = Channels::new();
    let mut g = Grants::new();
    let h = Actor::Host;
    // 4 observes 3: 3's data flows to 4, within 3's ceiling.
    g.grant(&t, &ch, h, Object::Cell(3), ask(Rights::OBSERVE, 4))
        .unwrap();
    // 2 may not feed 3, nor be observed by it.
    assert_eq!(
        g.grant(&t, &ch, h, Object::Cell(3), ask(Rights::INPUT, 2)),
        Err(Error::Denied)
    );
    assert_eq!(
        g.grant(&t, &ch, h, Object::Cell(2), ask(Rights::OBSERVE, 3)),
        Err(Error::Denied)
    );
    // A message right alone is no flow: the channel it opens is checked.
    g.grant(&t, &ch, h, Object::Cell(3), ask(Rights::MESSAGE, 2))
        .unwrap();
    // 3 may feed 2: nothing leaves through 2.
    g.grant(&t, &ch, h, Object::Cell(2), ask(Rights::INPUT, 3))
        .unwrap();
    // Holders of one accelerator are joined both ways (design D24).
    let terms = AccelTerms {
        models: 1,
        budget: AccelBudget {
            sessions: 4,
            ..AccelBudget::ZERO
        },
    };
    g.register_accel(9, terms).unwrap();
    let one = Ask {
        accel: AccelTerms {
            models: 1,
            budget: AccelBudget {
                sessions: 1,
                ..AccelBudget::ZERO
            },
        },
        ..ask(Rights::INFER, 4)
    };
    g.grant(&t, &ch, h, Object::Accel(9), one.clone()).unwrap();
    assert_eq!(
        g.grant(&t, &ch, h, Object::Accel(9), Ask { holder: 2, ..one }),
        Err(Error::Denied)
    );
    g.check(&t, &ch).unwrap();
}

/// Ancestors are a cell's trusted base: a channel to its parent with
/// egress never counts against its ceiling.
#[test]
fn ancestors_do_not_count() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 2, Egress::None, Egress::None);
    let mut ch = Channels::new();
    let mut g = Grants::new();
    let c = ch.create(&t, Actor::Cell(1), &none).unwrap();
    let [e0, e1] = Channels::endpoints(c);
    let both = Rights::SEND | Rights::RECEIVE;
    g.grant(&t, &ch, Actor::Cell(1), Object::Endpoint(e0), ask(both, 1))
        .unwrap();
    g.grant(&t, &ch, Actor::Cell(1), Object::Endpoint(e1), ask(both, 3))
        .unwrap();
    g.check(&t, &ch).unwrap();
    // Moved out from under them, the grandchild would be a proxy.
    let fresh = &mut || 77;
    t.reparent(3, HOST, Actor::Host, &none, 0, fresh).unwrap();
    assert_eq!(g.admits(&t, &[3]), Err(Error::Denied));
}

#[test]
fn a_cell_that_ends_takes_its_handles() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 1, Egress::None, Egress::None);
    let ch = Channels::new();
    let mut g = Grants::new();
    let on2 = g
        .grant(
            &t,
            &ch,
            Actor::Host,
            Object::Cell(2),
            ask(Rights::OBSERVE, 3),
        )
        .unwrap();
    let held = g
        .grant(
            &t,
            &ch,
            Actor::Host,
            Object::Cell(3),
            ask(Rights::OBSERVE, 2),
        )
        .unwrap();
    let passed = g
        .derive(&t, 3, on2, ask(Rights::OBSERVE, 3), &no_use)
        .unwrap();
    let kept = g
        .grant(
            &t,
            &ch,
            Actor::Host,
            Object::Cell(1),
            ask(Rights::OBSERVE, 2),
        )
        .unwrap();
    let from_kept = g
        .grant(
            &t,
            &ch,
            Actor::Host,
            Object::Cell(1),
            ask(Rights::OBSERVE, 3),
        )
        .unwrap();
    let mut out = Vec::new();
    t.end(2, 0, &mut || 50).unwrap();
    g.cell_gone(2, &mut collect(&mut out));
    out.sort_unstable();
    let mut want = vec![on2, passed, held, kept];
    want.sort_unstable();
    assert_eq!(out, want);
    assert!(g.get(from_kept).is_some());
    g.check(&t, &ch).unwrap();
}

/// Copies inherit their source's cell handles, derived from them, but no
/// control handle on the source's descendants and no endpoint (design
/// D13).
#[test]
fn copies_inherit_cell_handles() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 1, Egress::None, Egress::None);
    child(&mut t, 4, 2, Egress::None, Egress::None);
    let mut ch = Channels::new();
    let mut g = Grants::new();
    let h = Actor::Host;
    let on3 = g
        .grant(
            &t,
            &ch,
            h,
            Object::Cell(3),
            ask(Rights::MESSAGE | Rights::CONTROL, 2),
        )
        .unwrap();
    g.grant(&t, &ch, h, Object::Cell(4), ask(Rights::CONTROL, 2))
        .unwrap();
    let c = ch.create(&t, h, &none).unwrap();
    g.grant(&t, &ch, h, Object::Endpoint(2 * c), ask(Rights::SEND, 2))
        .unwrap();
    t.add_copies(2, &[5, 6], &none, &mut |_, _, _| {}).unwrap();
    let made = g.inherit(&t, 2, &[5, 6], |_| false).unwrap();
    assert_eq!(made.len(), 2, "one grant per copy");
    for &(from, copy, to) in &made {
        assert_eq!(from, on3);
        assert_eq!(g.get(to).unwrap().holder(), copy);
    }
    for copy in [5, 6] {
        let held: Vec<&Grant> = g
            .iter()
            .map(|(_, x)| x)
            .filter(|x| x.holder() == copy)
            .collect();
        assert_eq!(held.len(), 1, "copy {copy}");
        assert_eq!(held[0].object(), Object::Cell(3));
        assert_eq!(held[0].parent(), Some(on3));
        assert_eq!(held[0].grantor(), HOST);
    }
    // Revoked together with the source's.
    g.revoke(&t, h, on3, &mut |_, _| {}).unwrap();
    assert!(g.iter().all(|(_, x)| x.holder() == 2));
    assert_eq!(g.inherit(&t, 2, &[5], |_| false), Ok(Vec::new()));
    assert_eq!(g.inherit(&t, 2, &[99], |_| false), Err(Error::NotFound));
    g.check(&t, &ch).unwrap();
}

/// Design D8 of `add-volumes`: copies hold a volume on disk to read it alone,
/// and a view of files in memory as the source does.
#[test]
fn copies_only_read_volumes() {
    let mut t = root();
    for c in [2, 3] {
        child(&mut t, c, 1, Egress::None, Egress::None);
    }
    let (ch, mut g) = (Channels::new(), Grants::new());
    let both = Rights::READ | Rights::WRITE;
    for v in [7, 8] {
        let ask = Ask {
            label: Label::new(&[b'a' + v as u8]).unwrap(),
            ..ask(both, 2)
        };
        g.grant(&t, &ch, Actor::Host, Object::View(v), ask).unwrap();
    }
    t.add_copies(2, &[5], &none, &mut |_, _, _| {}).unwrap();
    assert_eq!(g.inherit(&t, 2, &[5], |v| v == 7).unwrap().len(), 2);
    let mut held: Vec<_> = g
        .held_by(5)
        .map(|(_, x)| (x.object(), x.rights()))
        .collect();
    held.sort_by_key(|h| h.0 == Object::View(8));
    let want = [(Object::View(7), Rights::READ), (Object::View(8), both)];
    assert_eq!(held, want);
    assert!(
        g.held_by(2).all(|(_, x)| x.rights() == both),
        "the source's"
    );
}

// Property tests.

#[derive(Debug, Clone)]
enum Op {
    /// A channel made by a cell or the host.
    Channel(Option<usize>),
    /// A channel the host makes between two cells, every right on each end.
    Pair(usize, usize),
    /// A grant by a cell or the host: an object (a cell, an endpoint, the
    /// accelerator), rights by bits, a holder.
    Grant(Option<usize>, u8, usize, u16, usize),
    /// A derivation: by the holder of a grant, rights by bits, a holder
    /// (itself or not).
    Derive(usize, u16, Option<usize>),
    /// A transfer of a grant over another to a cell.
    Transfer(usize, usize, usize, u16),
    Revoke(Option<usize>, usize),
    RevokeDerived(usize),
    Unlink(usize),
    End(usize),
    Copy(usize),
    /// A channel opened through a grant with the message right, by its
    /// holder.
    Open(usize),
}

fn arb_op() -> impl Strategy<Value = Op> {
    let i = || 0usize..64;
    let rights = || 0u16..0x1000;
    prop_oneof![
        1 => prop::option::of(i()).prop_map(Op::Channel),
        2 => (i(), i()).prop_map(|(a, b)| Op::Pair(a, b)),
        4 => (prop::option::of(i()), 0u8..3, i(), rights(), i())
            .prop_map(|(by, k, o, r, h)| Op::Grant(by, k, o, r, h)),
        4 => (i(), rights(), prop::option::of(i())).prop_map(|(g, r, h)| Op::Derive(g, r, h)),
        2 => (i(), i(), i(), rights()).prop_map(|(g, o, h, r)| Op::Transfer(g, o, h, r)),
        1 => (prop::option::of(i()), i()).prop_map(|(by, g)| Op::Revoke(by, g)),
        1 => i().prop_map(Op::RevokeDerived),
        1 => i().prop_map(Op::Unlink),
        1 => i().prop_map(Op::End),
        1 => i().prop_map(Op::Copy),
        2 => i().prop_map(Op::Open),
    ]
}

/// A tree of two domains with policies of every kind: the first a root
/// with egress `full` and children with `none`, a model rule, `full` and
/// a raised ceiling; the second a root with the model rule.
fn world() -> Tree {
    let model = Egress::rules(&[rule(Proto::Tcp, [10, 0, 2, 100], 32, 8080, 8080)]).unwrap();
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 1, model.clone(), model.clone());
    child(&mut t, 4, 1, Egress::Full, Egress::Full);
    child(&mut t, 5, 1, Egress::None, Egress::Full);
    child(&mut t, 6, 2, Egress::None, Egress::None);
    child(&mut t, 7, 4, Egress::Full, Egress::Full);
    let s = Spec {
        egress: model.clone(),
        ..spec(limits(64 * MIB, 32))
    };
    t.add_root(10, s, 0).unwrap();
    child(&mut t, 11, 10, model.clone(), model);
    child(&mut t, 12, 10, Egress::None, Egress::None);
    t
}

/// The accelerator of the property tests.
const ACCEL: AccelTerms = AccelTerms {
    models: 0b111,
    budget: AccelBudget {
        mem: 1 << 30,
        kv_host: 1 << 28,
        time: 1000,
        sessions: 16,
    },
};

/// Terms from `bits`: some of the models and a share of `of`.
fn terms(bits: u16, of: &AccelTerms) -> AccelTerms {
    let part = |x: u64| x / 4 * u64::from(bits >> 10 & 3);
    AccelTerms {
        models: of.models & u64::from(bits),
        budget: AccelBudget {
            mem: part(of.budget.mem),
            kv_host: part(of.budget.kv_host),
            time: part(u64::from(of.budget.time)) as u32,
            sessions: part(u64::from(of.budget.sessions)) as u32,
        },
    }
}

/// What a handle's own sessions use in the property tests: a little, by
/// grant number.
fn use_of(id: u32) -> AccelBudget {
    AccelBudget {
        sessions: id % 2,
        ..AccelBudget::ZERO
    }
}

struct World {
    tree: Tree,
    channels: Channels,
    grants: Grants,
    next: u32,
    /// Channels made, numbered from 0 (none ends in these tests).
    made: u32,
}

/// Every right, by bit.
const ALL: [Rights; 10] = [
    Rights::OBSERVE,
    Rights::INPUT,
    Rights::MESSAGE,
    Rights::CONTROL,
    Rights::SEND,
    Rights::RECEIVE,
    Rights::CARRY,
    Rights::INFER,
    Rights::COMPUTE,
    Rights::STATS,
];

/// The rights of `object`'s kind among the bits of `bits`.
pub(super) fn rights_of(object: Object, bits: u16) -> Rights {
    ALL.iter()
        .enumerate()
        .filter(|(i, r)| bits >> i & 1 == 1 && object.rights().contains(**r))
        .fold(Rights::NONE, |a, (_, r)| a | *r)
}

/// Rights asked of grant `src`: among its own, or (bit 11 of `bits`) any of
/// its kind, which may be more than it holds.
fn asked(src: &Grant, bits: u16) -> Rights {
    let any = rights_of(src.object(), bits);
    if bits & 1 << 11 != 0 {
        return any;
    }
    ALL.iter()
        .filter(|r| any.contains(**r) && src.rights().contains(**r))
        .fold(Rights::NONE, |a, r| a | *r)
}

/// Runs `op`; returns the grants a revocation should have removed.
fn apply(w: &mut World, op: &Op) -> Result<Vec<u32>, Error> {
    let cells: Vec<u32> = w.tree.iter().map(|n| n.id()).collect();
    let ids: Vec<u32> = w.grants.iter().map(|(id, _)| id).collect();
    let cell = |i: usize| cells[i % cells.len()];
    let grant = |i: usize| ids.get(i % ids.len().max(1)).copied().unwrap_or(u32::MAX);
    let actor = |i: Option<usize>| i.map_or(Actor::Host, |i| Actor::Cell(cell(i)));
    let World {
        tree,
        channels,
        grants,
        next,
        made,
    } = w;
    match *op {
        Op::Channel(by) => {
            channels.create(tree, actor(by), &none)?;
            *made += 1;
            Ok(vec![])
        }
        Op::Pair(a, b) => {
            let c = channels.create(tree, Actor::Host, &none)?;
            *made += 1;
            let all = Rights::SEND | Rights::RECEIVE | Rights::CARRY;
            let [e0, e1] = Channels::endpoints(c);
            let ask = |h| Ask {
                rights: all,
                holder: cell(h),
                ..Ask::default()
            };
            grants.grant(tree, channels, Actor::Host, Object::Endpoint(e0), ask(a))?;
            // Two requests: the second may be refused on its own.
            let _ = grants.grant(tree, channels, Actor::Host, Object::Endpoint(e1), ask(b));
            Ok(vec![])
        }
        Op::Grant(by, kind, o, bits, h) => {
            let object = match kind {
                0 => Object::Cell(cell(o)),
                1 => Object::Endpoint(o as u32 % (2 * *made).max(1)),
                _ => Object::Accel(1),
            };
            let a = Ask {
                rights: rights_of(object, bits),
                holder: cell(h),
                label: Label::default(),
                accel: if kind == 2 {
                    terms(bits, &ACCEL)
                } else {
                    AccelTerms::default()
                },
            };
            grants
                .grant(tree, channels, actor(by), object, a)
                .map(|_| vec![])
        }
        Op::Derive(g, bits, h) => {
            let from = grant(g);
            let src = grants.get(from).cloned();
            let holder = src.as_ref().map_or(0, |s| s.holder());
            let a = Ask {
                rights: src.as_ref().map_or(Rights::NONE, |s| asked(s, bits)),
                holder: h.map_or(holder, cell),
                label: Label::default(),
                accel: src
                    .as_ref()
                    .map_or(AccelTerms::default(), |s| terms(bits, s.accel())),
            };
            let id = grants.derive(tree, holder, from, a, &use_of)?;
            let (src, new) = (src.unwrap(), grants.get(id).unwrap());
            assert!(
                src.rights().contains(new.rights()),
                "a request raised rights"
            );
            assert!(new.accel().within(src.accel()), "a request widened terms");
            Ok(vec![])
        }
        Op::Transfer(g, o, h, bits) => {
            // Mostly over an endpoint that carries, of a grant its holder
            // has, to a holder of the peer.
            let pick = |v: Vec<u32>, i: usize| v.get(i % v.len().max(1)).copied();
            let carry = |x: &Grant| {
                matches!(x.object(), Object::Endpoint(_)) && x.rights().contains(Rights::CARRY)
            };
            let over = pick(
                grants
                    .iter()
                    .filter(|(_, x)| carry(x))
                    .map(|(i, _)| i)
                    .collect(),
                o,
            )
            .unwrap_or_else(|| grant(o));
            let by = grants.get(over).map_or(0, |x| x.holder());
            let mine = grants
                .iter()
                .filter(|(_, x)| x.holder() == by)
                .map(|(i, _)| i);
            let from = pick(mine.collect(), g).unwrap_or_else(|| grant(g));
            let src = grants.get(from).cloned();
            let peer = match grants.get(over).map(|x| x.object()) {
                Some(Object::Endpoint(e)) => Object::Endpoint(e ^ 1),
                _ => Object::Cell(0),
            };
            let receivers = grants.iter().filter(|(_, x)| x.object() == peer);
            let receiver = pick(receivers.map(|(_, x)| x.holder()).collect(), h);
            let a = Ask {
                rights: src.as_ref().map_or(Rights::NONE, |s| asked(s, bits)),
                holder: receiver.unwrap_or_else(|| cell(h)),
                label: Label::default(),
                accel: src
                    .as_ref()
                    .map_or(AccelTerms::default(), |s| terms(bits, s.accel())),
            };
            let id = grants.transfer(tree, by, from, over, a, &use_of)?;
            let (src, new) = (src.unwrap(), grants.get(id).unwrap());
            assert!(
                src.rights().contains(new.rights()),
                "a transfer raised rights"
            );
            assert!(new.accel().within(src.accel()), "a transfer widened terms");
            Ok(vec![])
        }
        Op::Revoke(by, g) => {
            let id = grant(g);
            let sub = subtree(grants, id);
            let mut out = Vec::new();
            grants.revoke(tree, actor(by), id, &mut collect(&mut out))?;
            out.sort_unstable();
            assert_eq!(out, sub, "revocation removes the derivation subtree");
            Ok(sub)
        }
        Op::RevokeDerived(g) => {
            let id = grant(g);
            let by = grants.get(id).map_or(0, |x| x.holder());
            let mut sub = subtree(grants, id);
            sub.retain(|&x| x != id);
            let mut out = Vec::new();
            grants.revoke_derived(by, id, &mut collect(&mut out))?;
            out.sort_unstable();
            assert_eq!(out, sub, "revocation removes the derivation subtree");
            Ok(sub)
        }
        Op::Unlink(g) => {
            let id = grant(g);
            let by = grants.get(id).map_or(0, |x| x.holder());
            grants.unlink(by, id).map(|_| vec![])
        }
        Op::End(c) => {
            let id = cell(c);
            if id == 1 {
                return Err(Error::Denied);
            }
            let ended = tree.end(id, 0, &mut || 999)?;
            for &p in &ended.promoted {
                grants.moved(tree, p);
            }
            for gone in ended.gone.iter().chain([&id]) {
                grants.cell_gone(*gone, &mut |_, _| {});
            }
            Ok(vec![])
        }
        Op::Copy(c) => {
            let source = cell(c);
            *next += 1;
            let copy = *next;
            tree.add_copies(source, &[copy], &none, &mut |_, _, _| {})?;
            let r = grants.inherit(tree, source, &[copy], |_| false);
            if r.is_err() {
                tree.end(copy, 0, &mut || 999).unwrap();
            }
            r.map(|_| vec![])
        }
        Op::Open(g) => {
            // Mostly through a grant with the message right.
            let message: Vec<u32> = grants
                .iter()
                .filter(|(_, x)| x.rights().contains(Rights::MESSAGE))
                .map(|(i, _)| i)
                .collect();
            let via = message
                .get(g % message.len().max(1))
                .copied()
                .unwrap_or_else(|| grant(g));
            let by = grants.get(via).map_or(0, |x| x.holder());
            let c = channels.create(tree, Actor::Cell(by), &none)?;
            *made += 1;
            let (mine, theirs) = grants.open_channel(tree, channels, by, via, c)?;
            let Object::Cell(t) = grants.get(via).unwrap().object() else {
                unreachable!("the message right is a cell's");
            };
            let (m, o) = (grants.get(mine).unwrap(), grants.get(theirs).unwrap());
            assert_eq!((m.holder(), o.holder()), (by, t));
            assert_eq!((m.grantor(), o.grantor()), (by, by));
            assert!(!m.rights().any(Rights::CARRY) && !o.rights().any(Rights::CARRY));
            Ok(vec![])
        }
    }
}

/// Grant `id` and every grant derived from it, by their parents.
fn subtree(g: &Grants, id: u32) -> Vec<u32> {
    let mut out: Vec<u32> = g.iter().map(|(x, _)| x).filter(|&x| x == id).collect();
    loop {
        let more: Vec<u32> = g
            .iter()
            .filter(|(x, y)| !out.contains(x) && y.parent().is_some_and(|p| out.contains(&p)))
            .map(|(x, _)| x)
            .collect();
        if more.is_empty() {
            out.sort_unstable();
            return out;
        }
        out.extend(more);
    }
}

fn world_state() -> World {
    let mut grants = Grants::new();
    grants.register_accel(1, ACCEL).unwrap();
    World {
        tree: world(),
        channels: Channels::new(),
        grants,
        next: 100,
        made: 0,
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    /// After any sequence of grants, derivations, transfers, revocations,
    /// ends and copies: no request raised rights, every revocation removed
    /// exactly the derivation subtree, control never flowed up, every
    /// exposure is within its ceiling, and every refusal changed nothing.
    #[test]
    fn grants_hold_under_any_operations(ops in prop::collection::vec(arb_op(), 1..60)) {
        let mut w = world_state();
        for op in &ops {
            let before = (w.grants.clone(), w.tree.clone());
            if apply(&mut w, op).is_err() {
                prop_assert_eq!(&w.grants, &before.0, "{:?} failed but changed the grants", op);
            }
            prop_assert_eq!(w.grants.check(&w.tree, &w.channels), Ok(()), "after {:?}", op);
            prop_assert_eq!(w.tree.check(), Ok(()));
        }
    }

    /// Every operation with any one of its allocations made to fail
    /// reports it and leaves the grants unchanged.
    #[test]
    fn grants_failed_allocations_change_nothing(ops in prop::collection::vec(arb_op(), 1..40)) {
        let mut w = world_state();
        for op in &ops {
            for k in 0.. {
                let before = (w.grants.clone(), w.tree.clone(), w.channels.clone(), w.next, w.made);
                FAIL_IN.with(|f| f.set(Some(k)));
                let r = apply(&mut w, op);
                FAIL_IN.with(|f| f.set(None));
                let failed = FAILED.with(|f| f.replace(false));
                if failed && r.is_err() {
                    prop_assert_eq!(r, Err(Error::NoMemory));
                    prop_assert_eq!(&w.grants, &before.0, "{:?} changed the grants", op);
                    (w.tree, w.channels, w.next, w.made) = (before.1, before.2, before.3, before.4);
                    continue;
                }
                prop_assert_eq!(w.grants.check(&w.tree, &w.channels), Ok(()));
                break;
            }
        }
    }
}

/// A handle sent to one holder of an endpoint and taken by another holder
/// of it becomes the taker's, after the checks every grant passes; a cell
/// that holds no receiving grant on the endpoint cannot take it.
#[test]
fn rehome_moves_a_received_handle() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None); // B
    child(&mut t, 3, 1, Egress::None, Egress::None); // C
    child(&mut t, 4, 1, Egress::None, Egress::None); // D
    let mut ch = Channels::new();
    let mut g = Grants::new();
    let a = Actor::Cell(1);
    let carry = ch.create(&t, a, &none).unwrap();
    let tool = ch.create(&t, a, &none).unwrap();
    let all = Rights::SEND | Rights::RECEIVE | Rights::CARRY;
    let [c0, c1] = Channels::endpoints(carry);
    let [t0, _] = Channels::endpoints(tool);
    let mine = g
        .grant(&t, &ch, a, Object::Endpoint(c0), ask(all, 1))
        .unwrap();
    g.grant(&t, &ch, a, Object::Endpoint(c1), ask(all, 2))
        .unwrap();
    g.grant(&t, &ch, a, Object::Endpoint(c1), ask(Rights::RECEIVE, 3))
        .unwrap();
    g.grant(&t, &ch, a, Object::Endpoint(c1), ask(Rights::SEND, 4))
        .unwrap();
    let src = g
        .grant(&t, &ch, a, Object::Endpoint(t0), ask(all, 1))
        .unwrap();
    let sent = g
        .transfer(&t, 1, src, mine, ask(Rights::SEND, 2), &no_use)
        .unwrap();
    let before = g.clone();
    assert_eq!(
        g.rehome(&t, sent, 4, Object::Endpoint(c1)),
        Err(Error::Denied),
        "D may only send on the endpoint"
    );
    assert_eq!(g, before, "a refused move changes nothing");
    g.rehome(&t, sent, 3, Object::Endpoint(c1)).unwrap();
    let moved = g.get(sent).unwrap();
    assert_eq!((moved.holder(), moved.grantor()), (3, 1));
    assert_eq!(moved.parent(), Some(src), "still revocable by the sender");
    assert_eq!(g.rehome(&t, sent, 3, Object::Endpoint(c1)), Ok(()));
    g.check(&t, &ch).unwrap();
}

/// Spec `cell-hierarchy`, "Accepting from the inbox": a cell with the
/// message right on another gives a channel it made to itself and to that
/// cell, sending and receiving but not carrying, both ends granted by it;
/// without the right, on a channel it did not make, or past a ceiling,
/// nothing is granted.
#[test]
fn open_channel_through_the_message_right() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 1, Egress::None, Egress::None);
    child(&mut t, 4, 1, Egress::Full, Egress::Full);
    let mut ch = Channels::new();
    let mut g = Grants::new();
    let host = Actor::Host;
    let message = g
        .grant(&t, &ch, host, Object::Cell(3), ask(Rights::MESSAGE, 2))
        .unwrap();
    let observe = g
        .grant(&t, &ch, host, Object::Cell(3), ask(Rights::OBSERVE, 2))
        .unwrap();
    let mine = ch.create(&t, Actor::Cell(2), &none).unwrap();
    let theirs = ch.create(&t, Actor::Cell(3), &none).unwrap();
    let before = g.clone();
    assert_eq!(
        g.open_channel(&t, &ch, 2, observe, mine),
        Err(Error::Denied)
    );
    assert_eq!(
        g.open_channel(&t, &ch, 3, message, mine),
        Err(Error::Denied)
    );
    assert_eq!(
        g.open_channel(&t, &ch, 2, message, theirs),
        Err(Error::Denied)
    );
    assert_eq!(g.open_channel(&t, &ch, 2, 99, mine), Err(Error::NotFound));
    assert_eq!(g, before, "a refusal changes nothing");
    let (a, b) = g.open_channel(&t, &ch, 2, message, mine).unwrap();
    let [e0, e1] = Channels::endpoints(mine);
    let both = Rights::SEND | Rights::RECEIVE;
    for (id, end, holder) in [(a, e0, 2), (b, e1, 3)] {
        let x = g.get(id).unwrap();
        assert_eq!(x.object(), Object::Endpoint(end));
        assert_eq!((x.holder(), x.grantor(), x.rights()), (holder, 2, both));
    }
    assert!(g.holds(3, Object::Endpoint(e1), Rights::RECEIVE));
    assert!(!g.holds(3, Object::Endpoint(e1), Rights::CARRY));
    // The opener revokes what it gave.
    let mut gone = Vec::new();
    g.revoke(&t, Actor::Cell(2), b, &mut collect(&mut gone))
        .unwrap();
    assert_eq!(gone, [b]);
    // To a cell whose egress is past the opener's ceiling: refused.
    let wide = g
        .grant(&t, &ch, host, Object::Cell(4), ask(Rights::MESSAGE, 2))
        .unwrap();
    let third = ch.create(&t, Actor::Cell(2), &none).unwrap();
    let before = g.clone();
    assert_eq!(g.open_channel(&t, &ch, 2, wide, third), Err(Error::Denied));
    assert_eq!(g, before);
    g.check(&t, &ch).unwrap();
}

/// Design D13: a cell resumed under a new identifier keeps what it held,
/// what it granted and the handles on it.
#[test]
fn a_resumed_cell_keeps_its_grants() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 1, Egress::None, Egress::None);
    child(&mut t, 4, 2, Egress::None, Egress::None);
    let mut ch = Channels::new();
    let mut g = Grants::new();
    let h = Actor::Host;
    let held = g
        .grant(&t, &ch, h, Object::Cell(3), ask(Rights::MESSAGE, 2))
        .unwrap();
    let on = g
        .grant(&t, &ch, h, Object::Cell(2), ask(Rights::OBSERVE, 3))
        .unwrap();
    let made = g
        .grant(
            &t,
            &ch,
            Actor::Cell(2),
            Object::Cell(4),
            ask(Rights::OBSERVE, 4),
        )
        .unwrap();
    let c = ch.create(&t, Actor::Cell(2), &none).unwrap();
    let end = g
        .grant(
            &t,
            &ch,
            Actor::Cell(2),
            Object::Endpoint(2 * c),
            ask(Rights::SEND, 2),
        )
        .unwrap();
    t.rekey(2, 7).unwrap();
    ch.rekey(2, 7);
    g.rekey(2, 7);
    let x = |id| g.get(id).unwrap().clone();
    assert_eq!((x(held).holder(), x(held).object()), (7, Object::Cell(3)));
    assert_eq!((x(on).holder(), x(on).object()), (3, Object::Cell(7)));
    assert_eq!((x(made).grantor(), x(made).holder()), (7, 4));
    assert_eq!(x(end).holder(), 7);
    g.check(&t, &ch).unwrap();
    // It still revokes what it granted.
    g.revoke(&t, Actor::Cell(7), made, &mut |_, _| {}).unwrap();
}

/// Design D13: a copy of a cell that holds both ends of a channel gets a
/// new channel, with grants of the same rights, labels and grantor; all or
/// none, within the copy's bound of channels.
#[test]
fn copies_get_grants_on_their_own_channels() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    let mut ch = Channels::new();
    let mut g = Grants::new();
    let c = ch.create(&t, Actor::Cell(1), &none).unwrap();
    let [a, b] = Channels::endpoints(c);
    let labelled = Ask {
        label: Label::new(b"loop").unwrap(),
        ..ask(Rights::SEND | Rights::CARRY, 2)
    };
    let ga = g
        .grant(&t, &ch, Actor::Cell(1), Object::Endpoint(a), labelled)
        .unwrap();
    let gb = g
        .grant(
            &t,
            &ch,
            Actor::Cell(1),
            Object::Endpoint(b),
            ask(Rights::RECEIVE, 2),
        )
        .unwrap();
    t.add_copies(2, &[3], &none, &mut |_, _, _| {}).unwrap();
    let d = ch.create(&t, Actor::Cell(3), &none).unwrap();
    let [na, nb] = Channels::endpoints(d);
    let pairs = g.copy_endpoints(&t, 2, 3, &[(a, na), (b, nb)]).unwrap();
    assert_eq!(pairs.len(), 2);
    assert_eq!((pairs[0].0, pairs[1].0), (ga, gb));
    let copy = g.get(pairs[0].1).unwrap();
    assert_eq!(copy.object(), Object::Endpoint(na));
    assert_eq!(copy.rights(), Rights::SEND | Rights::CARRY);
    assert_eq!((copy.holder(), copy.grantor()), (3, 1));
    assert_eq!(copy.label().as_bytes(), b"loop");
    assert_eq!(copy.parent(), None, "on a new channel");
    g.check(&t, &ch).unwrap();
    // Past the copy's bound of channels, nothing is granted.
    let before = g.clone();
    let many: Vec<(u32, u32)> = (0..CHANNELS_MAX).map(|_| (a, na)).collect();
    assert_eq!(
        g.copy_endpoints(&t, 2, 3, &many),
        Err(Error::TooManyHandles)
    );
    assert_eq!(g, before);
}

/// A step of the index tests: an operation of [`apply`], a received
/// handle moved to another holder of its endpoint, or a cell coming back
/// under a new identifier (a resume).
#[derive(Debug, Clone)]
enum Step {
    Op(Op),
    Rehome(usize, usize),
    Rekey(usize),
}

fn arb_step() -> impl Strategy<Value = Step> {
    prop_oneof![
        6 => arb_op().prop_map(Step::Op),
        1 => (0usize..64, 0usize..64).prop_map(|(g, r)| Step::Rehome(g, r)),
        1 => (0usize..64).prop_map(Step::Rekey),
    ]
}

/// Runs `step` on `w`.
fn step(w: &mut World, step: &Step) -> Result<(), Error> {
    let ids: Vec<u32> = w.grants.iter().map(|(id, _)| id).collect();
    let pick = |v: &[u32], i: usize| v.get(i % v.len().max(1)).copied();
    match *step {
        Step::Op(ref op) => apply(w, op).map(|_| ()),
        Step::Rehome(g, r) => {
            // To a holder of an endpoint with the receive right.
            let receivers: Vec<u32> = w
                .grants
                .iter()
                .filter(|(_, x)| {
                    matches!(x.object(), Object::Endpoint(_))
                        && x.rights().contains(Rights::RECEIVE)
                })
                .map(|(i, _)| i)
                .collect();
            let r = pick(&receivers, r).ok_or(Error::NotFound)?;
            let (holder, on) = {
                let x = w.grants.get(r).unwrap();
                (x.holder(), x.object())
            };
            let id = pick(&ids, g).ok_or(Error::NotFound)?;
            w.grants.rehome(&w.tree, id, holder, on)
        }
        Step::Rekey(c) => {
            let cells: Vec<u32> = w.tree.iter().map(|n| n.id()).collect();
            let old = cells[c % cells.len()];
            // Root 1 stays, as `Op::End` leaves it: the world keeps a cell.
            if old == 1 {
                return Err(Error::Denied);
            }
            w.next += 1;
            let new = w.next;
            w.tree.rekey(old, new).ok_or(Error::NotFound)?;
            w.grants.rekey(old, new);
            w.channels.rekey(old, new);
            Ok(())
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    /// Change `index-grants-per-cell`: after any sequence of operations,
    /// moves and rekeys, the grants each cell holds as the table finds
    /// them by its index are those a scan of the whole table finds, and
    /// so are its indices by object and grantor (`check`) and the
    /// channels each cell made.
    #[test]
    fn indices_match_a_full_scan(steps in prop::collection::vec(arb_step(), 1..80)) {
        let mut w = world_state();
        for s in &steps {
            let _ = step(&mut w, s);
            prop_assert_eq!(w.grants.check(&w.tree, &w.channels), Ok(()), "after {:?}", s);
            for n in w.tree.iter() {
                let indexed: Vec<u32> = w.grants.held_by(n.id()).map(|(i, _)| i).collect();
                let scanned: Vec<u32> = w
                    .grants
                    .iter()
                    .filter(|(_, x)| x.holder() == n.id())
                    .map(|(i, _)| i)
                    .collect();
                prop_assert_eq!(indexed, scanned, "cell {} after {:?}", n.id(), s);
                let made = (0..w.made).filter(|&c| w.channels.owner(c) == Some(n.id()));
                prop_assert_eq!(w.channels.owned(n.id()), made.count() as u32);
            }
        }
    }
}

/// Design D8 and D11: a view's writers reach its readers. The host shares
/// a view of cell 2 (egress `none`): a read-only view for a cell with
/// egress `full` would let 2's files out and is refused; a read-write
/// view for a cell without egress is taken, and then only a read-only
/// one can reach the cell with egress. Cells grant no view.
#[test]
fn views_flow_from_writers_to_readers() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 1, Egress::Full, Egress::Full);
    child(&mut t, 4, 1, Egress::None, Egress::None);
    let ch = Channels::new();
    let mut g = Grants::new();
    let h = Actor::Host;
    let (view, rw) = (Object::View(7), Rights::READ | Rights::WRITE);
    let own = g.grant(&t, &ch, h, view, ask(rw, 2)).unwrap();
    let before = g.clone();
    assert_eq!(
        g.grant(&t, &ch, h, view, ask(Rights::READ, 3)),
        Err(Error::Denied)
    );
    assert_eq!(g, before, "refusals change nothing");
    assert_eq!(
        g.grant(&t, &ch, Actor::Cell(1), view, ask(Rights::READ, 4)),
        Err(Error::Denied)
    );
    assert_eq!(
        g.grant(&t, &ch, h, view, ask(Rights::SEND, 4)),
        Err(Error::Invalid)
    );
    g.grant(&t, &ch, h, view, ask(rw, 4)).unwrap();
    g.check(&t, &ch).unwrap();
    // With 2 reading only, the view is a way from 3 into it, not out.
    g.revoke(&t, h, own, &mut |_, _| {}).unwrap();
    g.grant(&t, &ch, h, view, ask(Rights::READ, 2)).unwrap();
    assert_eq!(
        g.grant(&t, &ch, h, view, ask(Rights::READ, 3)),
        Err(Error::Denied),
        "4 still writes"
    );
    assert_eq!(g.on(view).count(), 2);
    g.check(&t, &ch).unwrap();
}

/// Design D11: copies share the live mounts of their source through
/// grants derived from its own, revoked with it.
#[test]
fn copies_share_views() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    let ch = Channels::new();
    let mut g = Grants::new();
    let v = g
        .grant(&t, &ch, Actor::Host, Object::View(1), ask(Rights::READ, 2))
        .unwrap();
    t.add_copies(2, &[5], &none, &mut |_, _, _| {}).unwrap();
    let made = g.inherit(&t, 2, &[5], |_| false).unwrap();
    assert_eq!(made.len(), 1);
    let copy = g.get(made[0].2).unwrap();
    assert_eq!((copy.object(), copy.holder()), (Object::View(1), 5));
    assert_eq!((copy.parent(), copy.rights()), (Some(v), Rights::READ));
    g.revoke(&t, Actor::Host, v, &mut |_, _| {}).unwrap();
    assert_eq!(g.on(Object::View(1)).count(), 0);
    g.check(&t, &ch).unwrap();
}

/// Design D8 and D11: a snapshot view is a flow from its owner to its
/// receiver at the grant, checked like any edge and leaving no handle.
#[test]
fn snapshot_view_flow_is_checked() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 1, Egress::Full, Egress::Full);
    let g = Grants::new();
    assert_eq!(g.admits_flow(&t, 2, 3), Err(Error::Denied));
    assert_eq!(g.admits_flow(&t, 3, 2), Ok(()));
    assert_eq!(g.admits_flow(&t, 2, 99), Err(Error::NotFound));
    assert_eq!(g.iter().count(), 0);
}

/// Whether some grant of `g` has control flowing up under `t`, by a scan
/// of the whole table.
fn control_flows_up(g: &Grants, t: &Tree) -> bool {
    g.iter().any(|(_, x)| match x.object() {
        Object::Cell(c) => {
            x.rights().any(Rights::CONTROL) && (x.holder() == c || t.is_ancestor(c, x.holder()))
        }
        _ => false,
    })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    /// Change `grant-gone-index`: after any operations, a move of any cell
    /// under any other (or to a root) is refused by `admits`, given the
    /// subtree that moved, whenever a scan of the whole table finds control
    /// flowing up under the moved tree.
    #[test]
    fn admits_matches_a_full_scan(
        steps in prop::collection::vec((arb_op(), 0usize..64, 0usize..64), 1..60),
    ) {
        let mut w = world_state();
        for (op, c, to) in &steps {
            let _ = apply(&mut w, op);
            let cells: Vec<u32> = w.tree.iter().map(|n| n.id()).collect();
            // Mostly the holder of a control handle, under its cell.
            let control: Vec<(u32, u32)> = w
                .grants
                .iter()
                .filter_map(|(_, x)| match x.object() {
                    Object::Cell(o) if x.rights().any(Rights::CONTROL) => Some((x.holder(), o)),
                    _ => None,
                })
                .collect();
            let (id, to) = match control.get(c % (2 * control.len()).max(1)) {
                Some(&pair) => pair,
                None => (
                    cells[c % cells.len()],
                    cells.get(to % (cells.len() + 1)).copied().unwrap_or(HOST),
                ),
            };
            let mut moved = w.tree.clone();
            if moved.reparent(id, to, Actor::Host, &none, 0, &mut || 999).is_err() {
                continue;
            }
            let sub = moved.subtree(id).unwrap();
            if control_flows_up(&w.grants, &moved) {
                prop_assert_eq!(
                    w.grants.admits(&moved, &sub),
                    Err(Error::Denied),
                    "{} under {} after {:?}",
                    id,
                    to,
                    op
                );
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    /// Design D9 of `park-idle-cells`: after any operations, the check of
    /// a planned move or narrowing, looked up through the change, answers
    /// as the check on the tree the change makes; planning changes nothing
    /// in the tree and is refused as the change itself is.
    #[test]
    fn a_planned_change_is_checked_as_made(
        steps in prop::collection::vec(
            (arb_op(), 0usize..64, 0usize..64, any::<bool>()),
            1..60,
        ),
    ) {
        let mut w = world_state();
        for (op, c, to, wide) in &steps {
            let _ = apply(&mut w, op);
            let cells: Vec<u32> = w.tree.iter().map(|n| n.id()).collect();
            let id = cells[c % cells.len()];
            let to = cells.get(to % (cells.len() + 1)).copied().unwrap_or(HOST);
            let ceiling = if *wide { Egress::Full } else { Egress::None };
            for narrow in [false, true] {
                let before = w.tree.clone();
                let mut t = w.tree.clone();
                let planned = match narrow {
                    false => t.plan_reparent(id, to, Actor::Host, &none, 0, &mut || 999, &mut |_| true),
                    true => t.plan_egress(id, Egress::None, ceiling.clone(), Actor::Host, &mut |_| true),
                };
                prop_assert_eq!(&t, &before, "planning changes nothing");
                let mut made = before.clone();
                let done = match narrow {
                    false => made.reparent(id, to, Actor::Host, &none, 0, &mut || 999),
                    true => made.set_egress(id, Egress::None, ceiling.clone(), Actor::Host),
                };
                let change = match planned {
                    Ok(change) => change,
                    Err(e) => {
                        prop_assert_eq!(done, Err(e));
                        continue;
                    }
                };
                prop_assert_eq!(done, Ok(()));
                let looked_up = w.grants.admits_change(&t, &change);
                let sub = change.cells().to_vec();
                t.make(change);
                prop_assert_eq!(&t, &made);
                t.check().unwrap();
                prop_assert_eq!(
                    looked_up,
                    w.grants.admits(&t, &sub),
                    "{} {} {} after {:?}",
                    if narrow { "narrowing" } else { "move" },
                    id,
                    to,
                    op
                );
            }
        }
    }
}

/// Design D9 of `park-idle-cells`: a leaf holding no handle whose egress
/// is not within its own ceiling is refused without the walk, as the walk
/// refuses it.
#[test]
fn a_bare_leaf_past_its_ceiling() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::Full, Egress::None);
    let g = Grants::new();
    assert_eq!(g.admits(&t, &[2]), Err(Error::Denied));
    assert_eq!(oracle::exposed(&g, &t, &[2], &[]), Err(Error::Denied));
    child(&mut t, 3, 1, Egress::None, Egress::None);
    assert_eq!(g.admits(&t, &[3]), Ok(()));
    // Design D10: with a child and no handle end, it is not walked, and
    // refused all the same.
    child(&mut t, 4, 2, Egress::None, Egress::None);
    assert_eq!(g.admits(&t, &[2]), Err(Error::Denied));
    assert_eq!(oracle::admits(&g, &t, &[2]), Err(Error::Denied));
}

/// Design D10 of `park-idle-cells`: the check counts no handle end of a
/// moved subtree under its new ancestors before the move is made, which
/// is sound because a cell's ceiling is within its parent's, whatever
/// moves it. A cell made, moved or given a ceiling wider than its
/// parent's is refused, or has its ceiling narrowed to the parent's.
#[test]
fn ceilings_stay_within_the_parents() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    let wide = Spec {
        ceiling: Some(Egress::Full),
        ..spec(limits(MIB / 64, 0))
    };
    assert_eq!(
        t.add_child(3, 2, wide.clone(), Actor::Host, &none),
        Err(Error::Denied)
    );
    t.add_child(3, 1, wide, Actor::Host, &none).unwrap();
    t.reparent(3, 2, Actor::Host, &none, 0, &mut || 999)
        .unwrap();
    assert_eq!(t.get(3).unwrap().ceiling(), &Egress::None);
    assert!(
        t.set_egress(3, Egress::None, Egress::Full, Actor::Host)
            .is_err()
    );
}

/// `full` is compared with every rule of a ceiling, one of which may be as
/// wide, and the check charges for each (design D2 of
/// `floor-openings-per-cell`).
#[test]
fn full_against_a_long_ceiling_is_charged() {
    let mut t = root();
    let web = Rule::new(Proto::Tcp, [192, 0, 2, 1], 32, 443, 443).unwrap();
    let long = Egress::rules(&[web; RULES_MAX]).unwrap();
    child(&mut t, 2, 1, Egress::None, long);
    child(&mut t, 3, 1, Egress::Full, Egress::Full);
    let ch = Channels::new();
    let mut g = Grants::new();
    let r = g.grant(
        &t,
        &ch,
        Actor::Cell(1),
        Object::Cell(3),
        ask(Rights::CONTROL, 2),
    );
    assert_eq!(r, Err(Error::Denied));
    assert!(g.work_spent() > RULES_MAX as u32, "{}", g.work_spent());
}

/// Design D10 of `park-idle-cells`, point 2: a subtree with handle ends
/// moved under a cell whose ancestors have none yet is walked from them as
/// the move would leave it. Cell 5 shares a channel with cell 2 (egress
/// `full`); moved under 4, it would let 3 (ceiling `none`) reach 2.
#[test]
fn a_move_brings_its_ends() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::Full, Egress::Full);
    child(&mut t, 3, 1, Egress::None, Egress::None);
    child(&mut t, 4, 3, Egress::None, Egress::None);
    let small = Spec {
        ceiling: Some(Egress::Full),
        ..spec(limits(MIB / 64, 0))
    };
    t.add_child(5, 1, small, Actor::Host, &none).unwrap();
    let mut ch = Channels::new();
    let mut g = Grants::new();
    let c = ch.create(&t, Actor::Cell(1), &none).unwrap();
    let [e0, e1] = Channels::endpoints(c);
    let all = Rights::SEND | Rights::RECEIVE;
    g.grant(&t, &ch, Actor::Cell(1), Object::Endpoint(e0), ask(all, 5))
        .unwrap();
    g.grant(&t, &ch, Actor::Cell(1), Object::Endpoint(e1), ask(all, 2))
        .unwrap();
    let change = t
        .plan_reparent(5, 4, Actor::Host, &none, 0, &mut || 999, &mut |_| true)
        .unwrap();
    let after = After::new(&t, &change);
    assert_eq!(
        oracle::admits(&g, after, change.cells()),
        Err(Error::Denied)
    );
    assert_eq!(g.admits_change(&t, &change), Err(Error::Denied));
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    /// Designs D9 and D10 of `park-idle-cells`: after any operations, the
    /// exposure check around every cell answers as the unbounded check
    /// before them (`oracle`), and so does a leaf holding no handle, with
    /// none on it, which is admitted without the walk.
    #[test]
    fn checks_and_bare_leaves_as_the_oracle(
        steps in prop::collection::vec(arb_op(), 1..60),
    ) {
        let mut w = world_state();
        // A root with 80 children: its walk passes the sorted array's
        // room into marks, and the places pass 64, the marks' first word.
        w.tree.add_root(1_000_000, spec(limits(64 * MIB, 80)), 0).unwrap();
        for id in 1_000_001..=1_000_080 {
            let s = spec(limits(MIB / 2, 0));
            w.tree.add_child(id, 1_000_000, s, Actor::Host, &none).unwrap();
        }
        for op in &steps {
            let _ = apply(&mut w, op);
        }
        for id in w.tree.iter().map(|n| n.id()) {
            prop_assert_eq!(
                w.grants.admits(&w.tree, &[id]),
                oracle::admits(&w.grants, &w.tree, &[id]),
                "around {}",
                id
            );
            let bare = w.tree.children(id).next().is_none()
                && w.grants.held_by(id).next().is_none()
                && w.grants.on(Object::Cell(id)).next().is_none();
            if bare {
                prop_assert_eq!(
                    w.grants.admits(&w.tree, &[id]),
                    oracle::exposed(&w.grants, &w.tree, &[id], &[]),
                    "leaf {}",
                    id
                );
            }
        }
    }
}

/// Change `add-signals`, design D1: the signal right is a cell right and a
/// flow to the cell. It is derived, passed over a channel and revoked like
/// any right, and a grant of it is held to the exposure ceiling.
#[test]
fn signal_right() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::None, Egress::None);
    child(&mut t, 3, 1, Egress::None, Egress::None);
    child(&mut t, 4, 1, Egress::Full, Egress::Full);
    assert!(Object::Cell(3).rights().contains(Rights::SIGNAL));
    assert!(!Object::Endpoint(0).rights().any(Rights::SIGNAL));
    let mut ch = Channels::new();
    let mut g = Grants::new();
    let h = Actor::Host;
    let signal = g
        .grant(&t, &ch, h, Object::Cell(3), ask(Rights::SIGNAL, 2))
        .unwrap();
    assert!(g.holds(2, Object::Cell(3), Rights::SIGNAL));
    assert!(
        !g.holds(2, Object::Cell(3), Rights::CONTROL),
        "nothing else"
    );
    // Derived: never more.
    assert_eq!(
        g.derive(
            &t,
            2,
            signal,
            ask(Rights::SIGNAL | Rights::INPUT, 2),
            &no_use
        ),
        Err(Error::Denied)
    );
    let mine = g
        .derive(&t, 2, signal, ask(Rights::SIGNAL, 2), &no_use)
        .unwrap();
    // Passed over a channel.
    let c = ch.create(&t, Actor::Cell(1), &none).unwrap();
    let [e0, e1] = Channels::endpoints(c);
    let all = Rights::SEND | Rights::RECEIVE | Rights::CARRY;
    let over = g
        .grant(&t, &ch, Actor::Cell(1), Object::Endpoint(e0), ask(all, 2))
        .unwrap();
    g.grant(&t, &ch, Actor::Cell(1), Object::Endpoint(e1), ask(all, 3))
        .unwrap();
    let passed = g
        .transfer(&t, 2, mine, over, ask(Rights::SIGNAL, 3), &no_use)
        .unwrap();
    assert!(g.holds(3, Object::Cell(3), Rights::SIGNAL));
    // Revoked with what was derived from it.
    let mut gone = Vec::new();
    g.revoke(&t, h, signal, &mut collect(&mut gone)).unwrap();
    assert!(gone.contains(&passed) && gone.contains(&mine));
    assert!(!g.holds(3, Object::Cell(3), Rights::SIGNAL));
    // A flow to the cell: from a cell without egress to one with egress,
    // refused as input is; the other way, nothing leaves.
    assert_eq!(
        g.grant(&t, &ch, h, Object::Cell(4), ask(Rights::SIGNAL, 2)),
        Err(Error::Denied)
    );
    g.grant(&t, &ch, h, Object::Cell(2), ask(Rights::SIGNAL, 4))
        .unwrap();
    g.check(&t, &ch).unwrap();
}

/// A step of [`bounded_checks_as_the_oracle`]: an operation on the grants,
/// a child made (egress `full` or `none`, cascading or promoted at its
/// parent's end), a move, or a narrowing to egress `none`.
#[derive(Debug, Clone)]
enum Shift {
    Op(Op),
    Child(usize, bool, bool),
    Reparent(usize, usize),
    Narrow(usize, bool),
}

fn arb_move() -> impl Strategy<Value = Shift> {
    prop_oneof![
        6 => arb_op().prop_map(Shift::Op),
        3 => (0usize..64, any::<bool>(), any::<bool>()).prop_map(|(c, f, p)| Shift::Child(c, f, p)),
        1 => (0usize..64, 0usize..65).prop_map(|(c, t)| Shift::Reparent(c, t)),
        1 => (0usize..64, any::<bool>()).prop_map(|(c, w)| Shift::Narrow(c, w)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, ..ProptestConfig::default() })]

    /// Design D10 of `park-idle-cells`: after random grants, transfers,
    /// revocations, ends with promotions, children, moves and narrowings,
    /// the bounded exposure check answers as the unbounded one (`oracle`)
    /// around every cell, for a grant about to be made between any two
    /// cells, and for every move or narrowing planned; and the kept counts
    /// of handle ends equal counts made afresh (`check`).
    #[test]
    fn bounded_checks_as_the_oracle(
        steps in prop::collection::vec((arb_move(), 0usize..64, 0usize..64, 0u16..0x1000), 1..50),
    ) {
        let mut w = world_state();
        for (step, a, b, bits) in &steps {
            let cells: Vec<u32> = w.tree.iter().map(|n| n.id()).collect();
            if cells.is_empty() {
                break;
            }
            let cell = |i: usize| cells[i % cells.len()];
            match step {
                Shift::Op(op) => {
                    let _ = apply(&mut w, op);
                }
                Shift::Child(c, full, promote) => {
                    let parent = cell(*c);
                    let egress = match full {
                        true => w.tree.get(parent).unwrap().egress().clone(),
                        false => Egress::None,
                    };
                    w.next += 1;
                    let s = Spec {
                        egress,
                        on_parent_end: if *promote { OnParentEnd::Promote } else { OnParentEnd::Cascade },
                        ..spec(limits(MIB / 64, 0))
                    };
                    let _ = w.tree.add_child(w.next, parent, s, Actor::Host, &none);
                }
                Shift::Reparent(c, to) => {
                    let (id, to) = (cell(*c), cells.get(to % (cells.len() + 1)).copied().unwrap_or(HOST));
                    if let Ok(change) = w.tree.plan_reparent(id, to, Actor::Host, &none, 0, &mut || 999, &mut |_| true) {
                        let checked = w.grants.admits_change(&w.tree, &change);
                        let after = After::new(&w.tree, &change);
                        prop_assert_eq!(checked, oracle::admits(&w.grants, after, change.cells()), "move of {} to {}", id, to);
                        if checked.is_ok() {
                            w.grants.room_to_move().unwrap();
                            w.tree.make(change);
                            w.grants.moved(&w.tree, id);
                        }
                    }
                }
                Shift::Narrow(c, wide) => {
                    let id = cell(*c);
                    let ceiling = if *wide { w.tree.get(id).unwrap().ceiling().clone() } else { Egress::None };
                    if let Ok(change) = w.tree.plan_egress(id, Egress::None, ceiling, Actor::Host, &mut |_| true) {
                        let checked = w.grants.admits_change(&w.tree, &change);
                        let after = After::new(&w.tree, &change);
                        prop_assert_eq!(checked, oracle::admits(&w.grants, after, change.cells()), "narrowing of {}", id);
                        if checked.is_ok() {
                            w.tree.make(change);
                        }
                    }
                }
            }
            prop_assert_eq!(w.grants.check(&w.tree, &w.channels), Ok(()), "after {:?}", step);
            let cells: Vec<u32> = w.tree.iter().map(|n| n.id()).collect();
            if cells.is_empty() {
                break;
            }
            let rights = Rights::from_bits(*bits & 0x0fff);
            let (h, x) = (cells[a % cells.len()], cells[b % cells.len()]);
            let (now, before) = w.grants.exposed_both(&w.tree, h, Object::Cell(x), rights);
            prop_assert_eq!(now, before, "a grant on {} to {}", x, h);
            for id in w.tree.iter().map(|n| n.id()) {
                crate::grants::steps();
                let admits = w.grants.admits(&w.tree, &[id]);
                // A few steps for each unit charged (D10, P2).
                let (steps, units) = (crate::grants::steps(), u64::from(w.grants.work_spent()));
                prop_assert!(steps <= 3 * units, "{} steps for {} units", steps, units);
                prop_assert_eq!(
                    admits,
                    oracle::admits(&w.grants, &w.tree, &[id]),
                    "around {} after {:?}",
                    id,
                    step
                );
            }
        }
    }
}

/// The shapes of design D10's table, `n` cells with ceiling `none` under a
/// parent with egress `full`: every grant that builds one is admitted, as
/// the oracle admits it, within the bound. Returns the most work a grant
/// took.
fn shape(n: u32, kind: &str) -> u32 {
    let mut t = Tree::new();
    let top = Spec {
        egress: Egress::Full,
        ..spec(limits(1 << 40, 2 * n + 64))
    };
    t.add_root(1, top, 0).unwrap();
    let mut ch = Channels::new();
    let mut g = Grants::new();
    let (mut most, mut made) = (0, 0);
    let mut give = |t: &Tree, ch: &Channels, g: &mut Grants, by: Actor, o: Object, a: Ask| {
        made += 1;
        let holder = a.holder;
        crate::grants::steps();
        let r = g.grant(t, ch, by, o, a);
        assert!(
            r.is_ok(),
            "{kind}: grant {made} on {o:?} to {holder}: {r:?}, {most} units before"
        );
        // The units charged bound the work done (D10, P2): a few steps a
        // unit, the shifts of a walk's sorted few cells among them.
        let (steps, units) = (crate::grants::steps(), u64::from(g.work_spent()));
        assert!(
            steps <= 3 * units,
            "{kind}: grant {made}: {steps} steps for {units} units"
        );
        most = most.max(g.work_spent());
    };
    let worker = |t: &mut Tree, id: u32, parent: u32, cells: u32| {
        let s = Spec {
            egress: Egress::None,
            ..spec(limits(MIB / 2 * u64::from(cells + 1), cells))
        };
        t.add_child(id, parent, s, Actor::Host, &none).unwrap();
    };
    let all = Rights::SEND | Rights::RECEIVE;
    let hub = |t: &mut Tree, id: u32, egress: Egress| {
        let s = Spec {
            egress,
            ..spec(limits(MIB / 2 * u64::from(n + 1), n))
        };
        t.add_child(id, 1, s, Actor::Host, &none).unwrap();
    };
    match kind {
        "hub-parent" | "hub-sibling" => {
            // A parent hub has network; a sibling hub reaches the
            // workers, so it has none, as they do.
            let parent = if kind == "hub-parent" { 2 } else { 1 };
            hub(
                &mut t,
                2,
                if parent == 2 {
                    Egress::Full
                } else {
                    Egress::None
                },
            );
            let [e0, e1] = Channels::endpoints(ch.create(&t, Actor::Cell(1), &none).unwrap());
            give(
                &t,
                &ch,
                &mut g,
                Actor::Cell(1),
                Object::Endpoint(e1),
                ask(all, 2),
            );
            for id in 10..10 + n {
                worker(&mut t, id, parent, 0);
                give(
                    &t,
                    &ch,
                    &mut g,
                    Actor::Cell(1),
                    Object::Endpoint(e0),
                    ask(all, id),
                );
            }
        }
        "pipeline" => {
            let mut last = None;
            for id in 10..10 + n {
                worker(&mut t, id, 1, 0);
                if let Some(e1) = last {
                    give(
                        &t,
                        &ch,
                        &mut g,
                        Actor::Cell(1),
                        Object::Endpoint(e1),
                        ask(all, id),
                    );
                }
                let [e0, e1] = Channels::endpoints(ch.create(&t, Actor::Cell(1), &none).unwrap());
                give(
                    &t,
                    &ch,
                    &mut g,
                    Actor::Cell(1),
                    Object::Endpoint(e0),
                    ask(all, id),
                );
                last = Some(e1);
            }
        }
        "accelerator" => {
            let terms = |sessions| AccelTerms {
                models: 1,
                budget: AccelBudget {
                    sessions,
                    ..AccelBudget::ZERO
                },
            };
            g.register_accel(9, terms(n)).unwrap();
            for id in 10..10 + n {
                worker(&mut t, id, 1, 0);
                let a = Ask {
                    accel: terms(1),
                    ..ask(Rights::INFER, id)
                };
                give(&t, &ch, &mut g, Actor::Host, Object::Accel(9), a);
            }
        }
        "view" => {
            let view = Object::View(7);
            worker(&mut t, 10, 1, 0);
            give(
                &t,
                &ch,
                &mut g,
                Actor::Host,
                view,
                ask(Rights::READ | Rights::WRITE, 10),
            );
            for id in 11..10 + n {
                worker(&mut t, id, 1, 0);
                give(&t, &ch, &mut g, Actor::Host, view, ask(Rights::READ, id));
            }
        }
        managers => {
            // A full tree of managers `depth` deep, as wide as `n` cells
            // allow, each cell with a channel to its manager.
            let depth: u32 = managers.trim_start_matches("managers-").parse().unwrap();
            let fan = (1..)
                .find(|f: &u32| (1..=depth).map(|d| f.pow(d)).sum::<u32>() >= n)
                .unwrap();
            let mut level = vec![1u32];
            let mut next = 10;
            for d in 1..=depth {
                let below: u32 = (1..=depth - d).map(|k| fan.pow(k)).sum();
                let mut made = Vec::new();
                for &m in &level {
                    for _ in 0..fan {
                        if next >= 10 + n {
                            break;
                        }
                        worker(&mut t, next, m, below);
                        if m != 1 {
                            let c = ch.create(&t, Actor::Cell(1), &none).unwrap();
                            let [e0, e1] = Channels::endpoints(c);
                            give(
                                &t,
                                &ch,
                                &mut g,
                                Actor::Cell(1),
                                Object::Endpoint(e1),
                                ask(all, m),
                            );
                            give(
                                &t,
                                &ch,
                                &mut g,
                                Actor::Cell(1),
                                Object::Endpoint(e0),
                                ask(all, next),
                            );
                        }
                        made.push(next);
                        next += 1;
                    }
                }
                level = made;
            }
        }
    }
    assert_eq!(g.check(&t, &ch), Ok(()), "{kind}");
    most
}

/// Design D10 of `park-idle-cells`, point 1 and the table of honest
/// shapes: each at 1,000 cells fits the bound, so no later change takes
/// one away unseen.
#[test]
fn honest_shapes_of_a_thousand_cells() {
    for (kind, n) in [
        ("hub-parent", 1000),
        ("hub-sibling", 1000),
        ("pipeline", 1000),
        ("accelerator", 1000),
        ("view", 1000),
        ("managers-3", 1000),
        ("managers-6", 1000),
    ] {
        let units = shape(n, kind);
        assert!(units < CHECK_WORK_MAX, "{kind}: {units} units");
    }
}

/// A channel between cells `a` and `b`, made by the root.
fn link(t: &Tree, ch: &mut Channels, g: &mut Grants, a: u32, b: u32) -> Result<(), Error> {
    let c = ch.create(t, Actor::Cell(1), &none)?;
    let [e0, e1] = Channels::endpoints(c);
    let all = Rights::SEND | Rights::RECEIVE;
    g.grant(t, ch, Actor::Cell(1), Object::Endpoint(e0), ask(all, a))?;
    g.grant(t, ch, Actor::Cell(1), Object::Endpoint(e1), ask(all, b))
        .map(|_| ())
}

/// The exposure check around every cell answers as the oracle.
fn as_the_oracle(t: &Tree, g: &Grants) {
    for id in t.iter().map(|n| n.id()) {
        assert_eq!(
            g.admits(t, &[id]),
            oracle::admits(g, t, &[id]),
            "around {id}"
        );
    }
}

/// Design D10 of `park-idle-cells`: a group of walkers skips its walk when
/// the cells its ceiling does not hold are all above it, and walks when
/// they are too many to keep, around 8 and 9 of them: a manager with
/// `full` linked to `extra` cells with `full`, and workers with `none`
/// below it, one linked to the manager.
#[test]
fn groups_with_their_offenders_few_or_many_as_the_oracle() {
    for extra in 4..=9 {
        let mut t = root();
        child(&mut t, 2, 1, Egress::Full, Egress::Full);
        child(&mut t, 3, 2, Egress::None, Egress::None);
        child(&mut t, 4, 2, Egress::None, Egress::None);
        let mut ch = Channels::new();
        let mut g = Grants::new();
        for k in 0..extra {
            child(&mut t, 10 + k, 1, Egress::Full, Egress::Full);
            link(&t, &mut ch, &mut g, 2, 10 + k).unwrap();
        }
        // The offenders reach the workers only through their manager.
        assert_eq!(link(&t, &mut ch, &mut g, 3, 2), Ok(()), "{extra} linked");
        as_the_oracle(&t, &g);
        // One reaching a worker directly is refused, few or many.
        assert_eq!(
            link(&t, &mut ch, &mut g, 4, 10),
            Err(Error::Denied),
            "{extra} linked"
        );
        as_the_oracle(&t, &g);
    }
}

/// Design D10 of `park-idle-cells`: an offender that stops being above a
/// group, by a move of the group or by its parent's end, makes it walk.
#[test]
fn an_offender_no_longer_above_as_the_oracle() {
    let mut t = root();
    child(&mut t, 2, 1, Egress::Full, Egress::Full);
    child(&mut t, 5, 2, Egress::None, Egress::None);
    let s = Spec {
        egress: Egress::None,
        ceiling: Some(Egress::None),
        on_parent_end: OnParentEnd::Promote,
        ..spec(limits(MIB, 2))
    };
    t.add_child(3, 5, s, Actor::Host, &none).unwrap();
    let mut ch = Channels::new();
    let mut g = Grants::new();
    link(&t, &mut ch, &mut g, 3, 2).unwrap();
    as_the_oracle(&t, &g);

    // Moved beside its manager's parent: the manager is no longer above.
    let change = t
        .plan_reparent(3, 1, Actor::Host, &none, 0, &mut || 999, &mut |_| true)
        .unwrap();
    let after = After::new(&t, &change);
    assert_eq!(
        oracle::admits(&g, after, change.cells()),
        Err(Error::Denied)
    );
    assert_eq!(g.admits_change(&t, &change), Err(Error::Denied));

    // Its parent ends and it is promoted: the same.
    let ended = t.end(5, 0, &mut || 999).unwrap();
    assert_eq!(ended.promoted, [3]);
    g.moved(&t, 3);
    g.cell_gone(5, &mut |_, _| {});
    assert_eq!(g.admits(&t, &[3]), Err(Error::Denied));
    as_the_oracle(&t, &g);
}

/// Design D10 of `park-idle-cells`: a cell whose two `cascade` children
/// have 513 `promote` children each ends: its end promotes 1,026 cells,
/// more than a cell can have children, and leaves room to refuse every
/// one of them. Their check in one hold costs only the one with handles:
/// the others, with no handle end, pass on their own.
#[test]
fn promotions_past_a_parents_children_are_checked_for_free() {
    let mut t = Tree::new();
    let s = Spec {
        egress: Egress::Full,
        weight: crate::limits::WEIGHT_MAX,
        ..spec(limits(4096 * MIB, 2048))
    };
    t.add_root(1, s, 0).unwrap();
    let narrow = |l, on_parent_end| Spec {
        egress: Egress::None,
        ceiling: Some(Egress::None),
        on_parent_end,
        // Each promoted root takes a part of the root's weight.
        weight: crate::limits::WEIGHT_MAX,
        ..spec(l)
    };
    let add = |t: &mut Tree, id, parent, s| t.add_child(id, parent, s, Actor::Host, &none).unwrap();
    add(
        &mut t,
        2,
        1,
        narrow(limits(2048 * MIB, 1100), OnParentEnd::Cascade),
    );
    let mut kept = Vec::new();
    for b in [3, 4] {
        add(
            &mut t,
            b,
            2,
            narrow(limits(1024 * MIB, 520), OnParentEnd::Cascade),
        );
        for k in 0..513 {
            let id = 100 + 1000 * (b - 2) + k;
            add(&mut t, id, b, narrow(limits(MIB, 0), OnParentEnd::Promote));
            kept.push(id);
        }
    }
    let mut ch = Channels::new();
    let mut g = Grants::new();
    link(&t, &mut ch, &mut g, kept[0], kept[1]).unwrap();
    let ended = t.end(2, 0, &mut || 999).unwrap();
    assert_eq!(ended.unfit.first(), None);
    assert_eq!(ended.promoted.len(), 1026);
    assert!(ended.refused.is_empty() && ended.refused.capacity() >= 1026);
    for &p in &ended.promoted {
        g.moved(&t, p);
    }
    for gone in ended.gone.iter().chain([&2]) {
        g.cell_gone(*gone, &mut |_, _| {});
    }
    g.begin_hold();
    for &p in &ended.promoted {
        assert_eq!(g.admits_promoted(&t, p), Ok(()), "cell {p} kept");
    }
    let all = g.work_spent();
    g.end_hold();
    g.begin_hold();
    for &p in &kept[..2] {
        g.admits_promoted(&t, p).unwrap();
    }
    assert_eq!(
        all,
        g.work_spent(),
        "the cells without handles cost nothing"
    );
    g.end_hold();
}
