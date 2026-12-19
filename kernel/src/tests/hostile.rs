//! Hostile tests of handles and channels (spec `cell-hierarchy`, task 2.8
//! of `add-cell-hierarchy`): cells that forge handle numbers, try to grow
//! their rights, pass sockets, proxy past a ceiling, keep what was revoked
//! and take control upwards; and two CPython agents talking over a
//! channel with unmodified `socket` code. The cells are
//! `cells/src/bin/handles.rs` and `cells/python/channel_pair.py`.

use super::handles::{go, handles, handles_in, output, until_printed};
use super::*;
use crate::cell::{Resume, no_files};
use alloc::format;
use alloc::string::String;
use rhizo_cap::{Actor, Egress, Error as CapError, Limits, Object, OnParentEnd, Rights, Spec};
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(forged_handle_numbers),
    ktest_case!(rights_cannot_grow),
    ktest_case!(socket_cannot_be_passed),
    ktest_case!(proxy_past_the_ceiling_refused),
    ktest_case!(revoked_everywhere),
    ktest_case!(control_never_flows_up),
    ktest_case!(cpython_agents_over_a_channel),
];

const MIB: u64 = 1 << 20;
const TALK: Rights = Rights::SEND.union(Rights::RECEIVE);
const CARRY: Rights = TALK.union(Rights::CARRY);

/// A child's spec: `mib` MiB, `cells` descendants, egress and ceiling.
fn child(mib: u64, cells: u32, egress: Egress, ceiling: Egress) -> Spec {
    Spec {
        limits: Limits {
            memory: mib * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells,
        },
        egress,
        ceiling: Some(ceiling),
        ..Spec::default()
    }
}

/// Makes cell `id` a root of `mib` MiB with room for `cells` descendants.
fn limit(host: &mut Host, id: u32, mib: u64, cells: u32) {
    let quota = Quota {
        memory: mib * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(id, quota, cells), "limits of cell {id}");
}

/// Design D9: every grant derived from another holds at most its rights.
fn no_right_grew(host: &mut Host) {
    let list = host.grant_list();
    for (g, x) in &list {
        let Some(p) = x.parent() else { continue };
        let (_, from) = list
            .iter()
            .find(|(id, _)| *id == p)
            .unwrap_or_else(|| panic!("grant {g} derives from {p}, not in the table"));
        assert!(
            from.rights().contains(x.rights()),
            "grant {g} holds {:?}, more than its source {p} ({:?})",
            x.rights(),
            from.rights()
        );
    }
}

/// The grants held by cell `id` or naming it.
fn grants_of(host: &mut Host, id: u32) -> Vec<u32> {
    host.grant_list()
        .into_iter()
        .filter(|(_, x)| x.holder() == id || x.object() == Object::Cell(id))
        .map(|(g, _)| g)
        .collect()
}

/// Runs `host` until every cell of `ids` ended.
fn until_ended(host: &mut Host, ids: &[u32]) {
    host.run(|h| ids.iter().all(|&c| h.finished(c).is_some()));
}

/// Spec `cell-hierarchy`, "A number is not a handle": a cell given the
/// descriptor numbers of another's endpoint, and the grant numbers of
/// another's handles, reaches nothing through them: the numbers name none
/// of its descriptors (or its own), no entry of its `/run/rhizo`, and no
/// authority in the kernel; it can make up no entry either. The cell the
/// endpoint leads to hears only from its holder.
fn forged_handle_numbers() {
    let mut host = Host::new();
    let leaker = handles(&mut host, no_files(), &[b"leak"]);
    let victim = handles(&mut host, no_files(), &[b"reply", b"link"]);
    let target = spawn(&mut host, "idle", &[]);
    let [link, other] = host
        .grant_channel(leaker, victim, TALK, b"link")
        .expect("a channel");
    let all = Rights::OBSERVE | Rights::INPUT | Rights::MESSAGE | Rights::CONTROL;
    let on_target = host
        .grant(Actor::Host, leaker, target, all, b"target")
        .expect("a handle with every right");
    let numbers: Vec<String> = [link, other, on_target]
        .iter()
        .map(|g| format!("{g}"))
        .collect();
    let mut args: Vec<&[u8]> = alloc::vec![b"forge"];
    args.extend(numbers.iter().map(String::as_bytes));
    let forger = handles(&mut host, no_files(), &args);
    host.grant_channel(leaker, forger, CARRY, b"leak")
        .expect("a channel");
    until_ended(&mut host, &[leaker, victim, forger]);
    let mut want = String::from("open 0 1 2 3\n");
    for fd in 4..7 {
        want += &format!("fd {fd} write -9 read -9 pass -9\n");
    }
    for g in &numbers {
        want += &format!("grant {g} cell -2 chan -2 connect -2\n");
    }
    want += "create -30 mkdir -30 rename -30\n";
    assert_eq!(output(&host, forger), want, "the forger reached nothing");
    assert_eq!(output(&host, leaker), "reply pong\nforger done\n");
    assert_eq!(
        output(&host, victim),
        "got mine\nthen eof\n",
        "the victim heard only from its peer"
    );
    // Numbers confer no authority in the kernel either.
    assert_eq!(
        host.kill_tree(target, Actor::Cell(forger)),
        Err(CapError::Denied),
        "the forger held nothing"
    );
    assert!(host.kill(target));
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, attenuation and transfer: no use of a handle
/// gives more rights than it holds. An endpoint that may only send, passed
/// on and sent back, may only send in every hand (no receive, no carry);
/// a cell handle that may only observe refuses input, messages and
/// control; and no handle takes a right of another kind of object.
fn rights_cannot_grow() {
    let mut host = Host::new();
    let a = handles_in(&mut host, &[b"give", b"carry", b"data"]);
    let b = handles_in(&mut host, &[b"take", b"carry"]);
    let c = handles_in(&mut host, &[b"after", b"data"]);
    host.grant_channel(a, b, CARRY, b"carry")
        .expect("a channel that carries");
    let [data, _] = host
        .grant_channel(a, c, Rights::SEND, b"data")
        .expect("a channel that only sends");
    until_printed(&mut host, b, "took 1 read -13 pass -13 write 1 back 4\n");
    until_printed(&mut host, a, "give 4 read -13 pass -13\nback 1 read -13\n");
    let list = host.grant_list();
    let passed: Vec<_> = list
        .iter()
        .filter(|(_, x)| x.parent() == Some(data))
        .collect();
    assert_eq!(passed.len(), 1, "one grant derived from A's: {list:?}");
    let (to_b, x) = passed[0];
    assert_eq!((x.holder(), x.grantor(), x.rights()), (b, a, Rights::SEND));
    let back = list
        .iter()
        .find(|(_, x)| x.parent() == Some(*to_b))
        .expect("the grant B sent back");
    assert_eq!((back.1.holder(), back.1.rights()), (a, Rights::SEND));
    no_right_grew(&mut host);
    // C writes while A and B still hold the channel's other end.
    go(&mut host, c);
    until_ended(&mut host, &[c]);
    assert_eq!(output(&host, c), "after read -13 write 1\n");
    for cell in [a, b] {
        go(&mut host, cell);
    }
    until_ended(&mut host, &[a, b]);
    // A cell handle that may only observe.
    let target = spawn(&mut host, "idle", &[]);
    let holder = handles(&mut host, no_files(), &[b"refused", b"t"]);
    assert_eq!(
        host.grant(Actor::Host, holder, target, Rights::CARRY, b"t"),
        Err(CapError::Invalid),
        "no right of an endpoint on a cell"
    );
    host.grant(Actor::Host, holder, target, Rights::OBSERVE, b"t")
        .expect("observe right");
    let by = Actor::Cell(holder);
    assert_eq!(host.kill_tree(target, by), Err(CapError::Denied));
    assert_eq!(
        host.suspend_tree(target, by).map(|s| s.len()),
        Err(CapError::Denied)
    );
    assert_eq!(
        host.set_policy(target, Egress::None, Egress::None, by),
        Err(CapError::Denied)
    );
    assert_eq!(host.reparent(target, holder, by), Err(CapError::Denied));
    no_right_grew(&mut host);
    until_ended(&mut host, &[holder]);
    assert_eq!(
        output(&host, holder),
        "connect -13 observe 0 input -13\n",
        "observing only"
    );
    assert!(host.kill(target));
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "A socket to the outside": a cell whose egress
/// reaches the outside tries to hand its child, whose egress is `none`,
/// every kind of descriptor that is no handle (a connection through the
/// card where there is one, loopback connections, a listener, a datagram
/// socket, a pipe, a file, an `epoll` instance, an event counter, its
/// inbox, its generation file, a socket not connected), then a handle
/// together with a socket. Each `sendmsg` fails with `EPERM` and the child
/// receives nothing but the plain message that follows.
fn socket_cannot_be_passed() {
    let mut host = Host::new();
    let echo = crate::wire::options().echo;
    let outside = echo
        .filter(|_| host.wire_address(10_000_000_000).is_some())
        .map(super::net::endpoint);
    let mut args: Vec<&[u8]> = alloc::vec![b"smuggle", b"carry"];
    args.extend(outside.as_deref().map(str::as_bytes));
    let parent = handles_in(&mut host, &args);
    limit(&mut host, parent, 32, 2);
    let egress = match outside {
        Some(_) => crate::wire::echo_egress(),
        None => Egress::Full,
    };
    assert!(host.set_egress(parent, egress));
    let kid = handles(&mut host, no_files(), &[b"count", b"carry"]);
    host.adopt(
        kid,
        parent,
        child(8, 0, Egress::None, Egress::None),
        Actor::Host,
    )
    .expect("placed");
    host.grant_channel(parent, kid, CARRY, b"carry")
        .expect("a channel to its child");
    until_ended(&mut host, &[kid]);
    go(&mut host, parent);
    until_ended(&mut host, &[parent]);
    let mut want = String::new();
    for kind in [
        "tcp",
        "listener",
        "accepted",
        "udp",
        "pipe",
        "file",
        "epoll",
        "eventfd",
        "inbox",
        "generation",
        "unconnected",
    ] {
        want += &format!("{kind} -1\n");
    }
    if outside.is_some() {
        want += "outside -1\n";
    }
    want += "mixed -1\n";
    assert_eq!(output(&host, parent), want, "every one refused");
    assert_eq!(output(&host, kid), "end fds 0 flags 0\n", "nothing came");
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "No proxy to the internet", and design D8: no
/// grant, transfer, opened channel or promotion lets a cell's data reach a
/// cell whose egress is wider than its ceiling, directly or through a
/// third cell; a parent cannot hand its child its own way out; raising
/// the ceiling is what allows it, and a ceiling cannot be narrowed below
/// what the cell's handles reach.
fn proxy_past_the_ceiling_refused() {
    let mut host = Host::new();
    let parent = handles_in(&mut host, &[b"pass", b"carry", b"tool", b"1"]);
    limit(&mut host, parent, 64, 8);
    assert!(host.set_egress(parent, Egress::Full));
    let narrow = || child(8, 0, Egress::None, Egress::None);
    let n = handles_in(&mut host, &[b"after", b"carry"]);
    let m = spawn(&mut host, "idle", &[]);
    let f = spawn(&mut host, "idle", &[]);
    let opener = handles(&mut host, no_files(), &[b"client", b"f"]);
    for cell in [n, m, opener] {
        host.adopt(cell, parent, narrow(), Actor::Host)
            .expect("placed");
    }
    host.adopt(
        f,
        parent,
        child(8, 0, Egress::Full, Egress::Full),
        Actor::Host,
    )
    .expect("placed");
    assert_eq!(
        host.grant_channel(n, f, TALK, b"peer"),
        Err(CapError::Denied),
        "none to full"
    );
    host.grant_channel(n, m, TALK, b"mid")
        .expect("none to none");
    assert_eq!(
        host.grant_channel(m, f, TALK, b"peer"),
        Err(CapError::Denied),
        "n would reach f through m"
    );
    // One way only: f's output may reach n, nothing of n's may reach f.
    host.grant(Actor::Host, n, f, Rights::OBSERVE, b"f")
        .expect("n observes f");
    for (holder, target, rights) in [
        (n, f, Rights::INPUT),
        (n, f, Rights::CONTROL),
        (f, n, Rights::OBSERVE),
        (f, m, Rights::OBSERVE),
    ] {
        assert_eq!(
            host.grant(Actor::Host, holder, target, rights, b"x"),
            Err(CapError::Denied),
            "{holder} on {target} with {rights:?}"
        );
    }
    // The message right is checked when a channel is opened with it.
    host.grant(Actor::Host, opener, f, Rights::MESSAGE, b"f")
        .expect("message right");
    // A parent reaches its children, but cannot hand one its own way out.
    host.grant_channel(parent, f, TALK, b"tool")
        .expect("to its child with full");
    host.grant_channel(parent, n, CARRY, b"carry")
        .expect("to its child with none");
    until_printed(&mut host, parent, "pass -13\n");
    until_ended(&mut host, &[opener]);
    assert_eq!(output(&host, opener), "connect -13\n");
    // Raising the ceiling allows it; narrowing it back is refused while
    // the channel is there.
    host.set_policy(n, Egress::None, Egress::Full, Actor::Host)
        .expect("ceiling raised");
    assert_eq!(
        host.grant_channel(n, f, TALK, b"peer"),
        Err(CapError::Denied),
        "m's data would reach f through n"
    );
    host.set_policy(m, Egress::None, Egress::Full, Actor::Host)
        .expect("ceiling raised");
    host.grant_channel(n, f, TALK, b"peer")
        .expect("within both ceilings");
    assert_eq!(
        host.set_policy(n, Egress::None, Egress::None, Actor::Host),
        Err(CapError::Denied),
        "its handles reach full"
    );
    go(&mut host, n);
    until_ended(&mut host, &[n]);
    assert_eq!(output(&host, n), "after read -11 write 1\n", "nothing came");
    go(&mut host, parent);
    until_ended(&mut host, &[parent]);
    assert_eq!(output(&host, parent), "pass -13\nafter read -11 write 1\n");
    for cell in [m, f] {
        assert_eq!(host.finished(cell).map(|x| x.ending), Some(Ending::Killed));
    }
    assert!(host.tree().is_empty());
    promoted_while_suspended();
}

/// Design D8 and D13: a suspended cell promoted at its parent's end is
/// checked as a live one is: if a handle would then let its data reach a
/// former ancestor's wider egress, it ends instead of becoming a root.
fn promoted_while_suspended() {
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    limit(&mut host, root, 32, 8);
    assert!(host.set_egress(root, Egress::Full));
    let parent = spawn(&mut host, "idle", &[]);
    host.adopt(
        parent,
        root,
        child(16, 2, Egress::None, Egress::None),
        Actor::Host,
    )
    .expect("placed");
    let kept = spawn(&mut host, "idle", &[]);
    let promote = Spec {
        on_parent_end: OnParentEnd::Promote,
        ..child(4, 0, Egress::None, Egress::None)
    };
    host.adopt(kept, parent, promote, Actor::Host)
        .expect("placed");
    host.grant(Actor::Host, root, kept, Rights::OBSERVE, b"kept")
        .expect("an ancestor observes");
    host.run(|h| h.output(kept).is_some_and(|o| o == b"idle\n"));
    let snapshot = host.suspend(kept).expect("suspended");
    host.take_finished(); // its record as suspended
    assert!(host.kill(parent));
    assert_eq!(
        host.finished(kept).map(|f| f.ending),
        Some(Ending::Killed),
        "it would have left its ceiling: it ends, suspended or not"
    );
    assert!(host.tree().get(kept).is_none());
    assert!(grants_of(&mut host, kept).is_empty(), "its handles went");
    crate::cell::close_parked(&snapshot);
    host.drop_snapshot(&snapshot);
    assert!(host.kill(root));
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, revocation, and spec `snapshots`: a revoked
/// handle is gone everywhere at once, in every hand it was passed to, in
/// a message still on its way, in a suspended holder and in copies; and
/// a cell killed while suspended leaves no grant behind.
fn revoked_everywhere() {
    passed_on_then_revoked();
    revoked_in_copies();
    killed_while_suspended();
}

/// "Revoked while passed on": B holds one end of the host's channel to
/// X, passes it to C twice (C takes the first, the second waits in its
/// queue) and C is suspended; the host revokes B's grant: B, C (once
/// resumed) and the handle still on its way all read end of file and
/// fail writes with `EPIPE`, and X's end, whose peer is gone, too.
fn passed_on_then_revoked() {
    let mut host = Host::new();
    let x = handles_in(&mut host, &[b"after", b"tool"]);
    let b = handles_in(&mut host, &[b"pass", b"carry", b"tool", b"2"]);
    let c = handles_in(&mut host, &[b"hold", b"carry"]);
    let [_, tool] = host.grant_channel(x, b, TALK, b"tool").expect("a channel");
    host.grant_channel(b, c, CARRY, b"carry")
        .expect("a channel that carries");
    until_printed(&mut host, b, "pass 0 0\n");
    until_printed(&mut host, c, "took 1\n");
    let derived = |host: &mut Host| {
        host.grant_list()
            .into_iter()
            .filter(|(_, g)| g.parent() == Some(tool))
            .count()
    };
    assert_eq!(derived(&mut host), 2, "one taken, one on its way");
    no_right_grew(&mut host);
    let snapshot = host.suspend(c).expect("suspended");
    host.revoke(Actor::Host, tool).expect("revoked");
    assert_eq!(derived(&mut host), 0, "what was derived went with it");
    let c = host
        .resume(snapshot, Resume::Lazy, true, false)
        .expect("resumed");
    for cell in [x, b, c] {
        go(&mut host, cell);
    }
    until_ended(&mut host, &[x, b, c]);
    assert_eq!(output(&host, b), "pass 0 0\nafter read 0 write -32\n");
    assert_eq!(
        output(&host, c),
        "held read 0 write -32\nlater 1 read 0\n",
        "suspended, and on its way"
    );
    assert_eq!(output(&host, x), "after read 0 write -32\n", "its peer");
    assert!(host.tree().is_empty());
}

/// Copies inherit cell handles as grants derived from their source's
/// (design D13): revoking the source's takes the copies' too, and their
/// entries refuse every use.
fn revoked_in_copies() {
    let mut host = Host::new();
    let target = handles(&mut host, no_files(), &[b"serve"]);
    let holder = handles_in(&mut host, &[b"later", b"t"]);
    let g = host
        .grant(Actor::Host, holder, target, Rights::MESSAGE, b"t")
        .expect("message right");
    let copy = host.fork(holder, 1).expect("forked")[0];
    let inherited: Vec<_> = host
        .grant_list()
        .into_iter()
        .filter(|(_, x)| x.holder() == copy)
        .collect();
    assert_eq!(inherited.len(), 1, "{inherited:?}");
    assert_eq!(
        inherited[0].1.parent(),
        Some(g),
        "derived from its source's"
    );
    host.revoke(Actor::Host, g).expect("revoked");
    assert!(grants_of(&mut host, copy).is_empty());
    assert!(host.held(holder).is_empty());
    for cell in [holder, copy] {
        go(&mut host, cell);
    }
    until_ended(&mut host, &[holder, copy]);
    for cell in [holder, copy] {
        assert_eq!(output(&host, cell), "connect -13\n", "cell {cell}");
    }
    assert!(host.kill(target));
    assert!(host.tree().is_empty());
}

/// A suspended cell holding a cell handle and a channel end, and named by
/// another's handle, is killed as the control kernel kills one (its parked
/// sockets closed, its snapshot dropped), directly, after a resume and a
/// second suspension, and with its parent's subtree: no grant it held or
/// that named it is left, and its peer reads end of file.
fn killed_while_suspended() {
    let mut host = Host::new();
    let target = spawn(&mut host, "idle", &[]);
    // Each: a suspended cell, how it ends, whether it is resumed first.
    for (round, tree) in [(0, false), (1, false), (2, true)] {
        let parent = spawn(&mut host, "idle", &[]);
        limit(&mut host, parent, 32, 2);
        let held = handles_in(&mut host, &[b"after", b"link"]);
        host.adopt(
            held,
            parent,
            child(8, 0, Egress::None, Egress::None),
            Actor::Host,
        )
        .expect("placed");
        let peer = handles_in(&mut host, &[b"after", b"link"]);
        host.grant(Actor::Host, held, target, Rights::OBSERVE, b"t")
            .expect("a cell handle");
        host.grant(Actor::Host, peer, held, Rights::OBSERVE, b"held")
            .expect("a handle on it");
        host.grant_channel(held, peer, TALK, b"link")
            .expect("a channel");
        let mut snapshot = host.suspend(held).expect("suspended");
        let mut id = held;
        if round == 1 {
            id = host
                .resume(snapshot, Resume::Lazy, true, false)
                .expect("resumed");
            assert_eq!(grants_of(&mut host, id).len(), 3, "its grants follow it");
            snapshot = host.suspend(id).expect("suspended again");
        }
        assert_eq!(grants_of(&mut host, id).len(), 3, "kept while suspended");
        if tree {
            host.kill_tree(parent, Actor::Host).expect("killed");
        } else {
            crate::cell::close_parked(&snapshot);
            host.drop_snapshot(&snapshot);
        }
        let left: Vec<_> = host
            .grant_list()
            .into_iter()
            .filter(|(_, x)| x.holder() == id || x.object() == Object::Cell(id))
            .collect();
        assert!(left.is_empty(), "round {round}: grants left {left:?}");
        assert!(
            matches!(host.held(peer)[..], [(_, Object::Endpoint(_))]),
            "round {round}: only its own end of the channel"
        );
        go(&mut host, peer);
        until_ended(&mut host, &[peer]);
        assert_eq!(output(&host, peer), "after read 0 write -32\n");
        if tree {
            crate::cell::close_parked(&snapshot);
        } else {
            assert!(host.kill(parent));
        }
    }
    assert!(host.kill(target));
    assert!(host.grant_list().is_empty(), "no grant left");
    assert!(host.tree().is_empty());
}

/// Design D2 and D9, "Control flows down": a control handle on a cell is
/// never held by the cell or a descendant of it, whoever grants it and
/// however the tree changes: granted, re-parented or placed under it, or
/// with an ancestor moved there. A copy of the controlled cell is not
/// controlled, and a copy of an ancestor holds no control on the
/// ancestor's descendants.
fn control_never_flows_up() {
    let mut host = Host::new();
    let top = spawn(&mut host, "idle", &[]);
    limit(&mut host, top, 28, 20);
    // Room under `mid` and `low` for the moves below, so control is what
    // refuses them.
    let roomy = |mib, cells, sockets| {
        let spec = child(mib, cells, Egress::None, Egress::None);
        Spec {
            limits: Limits {
                sockets,
                ..spec.limits
            },
            ..spec
        }
    };
    let mid = spawn(&mut host, "idle", &[]);
    host.adopt(mid, top, roomy(12, 8, 96), Actor::Host)
        .expect("placed");
    let low = spawn(&mut host, "idle", &[]);
    host.adopt(low, mid, roomy(6, 3, 48), Actor::Host)
        .expect("placed");
    for (holder, target) in [(mid, mid), (low, mid), (mid, top), (low, top)] {
        for rights in [Rights::CONTROL, Rights::CONTROL | Rights::OBSERVE] {
            assert_eq!(
                host.grant(Actor::Host, holder, target, rights, b"up"),
                Err(CapError::Denied),
                "control of {target} to {holder}"
            );
        }
    }
    // A root holding control on `mid`, and another holding that root.
    let outer = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 4 * MIB,
        sockets: 32,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(outer, quota, 2), "limits of the outer root");
    let holder = spawn(&mut host, "idle", &[]);
    host.adopt(holder, outer, roomy(1, 0, 4), Actor::Host)
        .expect("placed");
    host.grant(Actor::Host, holder, mid, Rights::CONTROL, b"mid")
        .expect("control flowing down");
    let before = host.tree().clone();
    for (cell, to) in [(holder, mid), (holder, low), (outer, mid), (outer, low)] {
        assert_eq!(
            host.reparent(cell, to, Actor::Host),
            Err(CapError::Denied),
            "{cell} under {to}"
        );
    }
    assert_eq!(
        host.reparent(holder, mid, Actor::Cell(holder)),
        Err(CapError::Denied),
        "through its own handle"
    );
    assert_eq!(*host.tree(), before, "refusals change nothing");
    // Its control is on `mid` only: not on a copy of it, nor on `low`.
    let copy = host.fork(mid, 1).expect("forked")[0];
    let by = Actor::Cell(holder);
    assert_eq!(host.kill_tree(copy, by), Err(CapError::Denied), "a copy");
    assert_eq!(host.kill_tree(low, by), Err(CapError::Denied), "below it");
    // A copy of an ancestor holds no control on its descendants.
    host.grant(Actor::Host, top, low, Rights::CONTROL, b"low")
        .expect("control on a descendant");
    let top_copy = host.fork(top, 1).expect("forked")[0];
    assert!(
        !host
            .held(top_copy)
            .iter()
            .any(|&(_, o)| o == Object::Cell(low)),
        "a copy has no children to control"
    );
    // The holder still controls `mid`, and its subtree with it.
    host.kill_tree(mid, by).expect("killed through its handle");
    for cell in [mid, low] {
        assert_eq!(host.finished(cell).map(|f| f.ending), Some(Ending::Killed));
    }
    no_right_grew(&mut host);
    for cell in [top, top_copy, outer] {
        host.kill_tree(cell, Actor::Host).expect("killed");
    }
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "Unmodified Python": two CPython cells connect
/// `SOCK_SEQPACKET` sockets to the channel the host granted them as
/// `/run/rhizo/chan/peer`, wait on them with `selectors`, and exchange
/// messages of up to 64 KiB (`cells/python/channel_pair.py`): each arrives
/// whole and in order, and the end that closes gives the other end of
/// file. Built only when CPython's source is given (`RHIZO_CPYTHON_SRC`);
/// otherwise the test says it did not run.
fn cpython_agents_over_a_channel() {
    let image = crate::cell::test_image("cpython");
    let Some(files) = crate::cell::cpython_files() else {
        arch::console::BootConsole.write_bytes(b"(CPython not built: not run) ");
        return;
    };
    let mut host = Host::new();
    let argv = |role: &'static [u8]| [&b"/usr/bin/python3"[..], b"/app/channel_pair.py", role];
    let ask = host
        .spawn_with_files(image, &argv(b"ask"), files.clone(), true, false)
        .expect("spawn");
    let answer = host
        .spawn_with_files(image, &argv(b"answer"), files, true, false)
        .expect("spawn");
    host.grant_channel(ask, answer, TALK, b"peer")
        .expect("a channel");
    until_ended(&mut host, &[ask, answer]);
    assert_eq!(
        ended(&host, ask),
        (
            Ending::Exit(0),
            "asked 8, answers whole and in order\n".into()
        )
    );
    assert_eq!(
        ended(&host, answer),
        (
            Ending::Exit(0),
            "answered 8 whole and in order, then end of file\n".into()
        )
    );
    assert!(host.tree().is_empty());
}
