//! Network budgets and deadlines (change `add-budgets-v2`): the rate and
//! connections a budget holds through the network card, loopback left
//! uncharged, children sharing their owner's budget and carving theirs
//! from it, a deadline's clock counting live time across suspend, resume,
//! copies and templates, and its action reaching a subtree.

use super::*;
use crate::cell::now_ns;
use rhizo_cap::{
    Actor, Error as TreeError, HOST, Limits, NetBudget, OnDeadline, OnParentEnd, Spec,
};
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(the_rate_is_held_through_the_card, 60),
    ktest_case!(loopback_is_not_charged, 20),
    ktest_case!(connections_are_held_and_shared_by_children, 30),
    ktest_case!(a_carved_budget_must_fit),
    ktest_case!(the_sockets_follow_every_change, 10),
    ktest_case!(the_deadline_counts_live_time, 20),
    ktest_case!(budgets_set_while_suspended_hold, 20),
    ktest_case!(the_action_reaches_the_subtree, 10),
    ktest_case!(promoted_cells_keep_the_deadline, 20),
    ktest_case!(copies_and_templates_keep_the_time_left, 10),
];

const MS: u64 = 1_000_000;
const MIB: u64 = 1 << 20;

/// The echo server's address as `reach` and `loopback` take it, once the
/// card has an address; `None` (the test says it did not run) without a
/// card and an echo server.
fn echo(host: &mut Host) -> Option<([u8; 4], u16)> {
    let Some(at) = crate::wire::options().echo else {
        arch::console::BootConsole.write_bytes(b"(no network card and echo server: not run) ");
        return None;
    };
    assert!(
        host.wire_address(10_000_000_000).is_some(),
        "the card gets an address"
    );
    Some(at)
}

fn budget(bps: u64, conns: u32) -> Option<Option<NetBudget>> {
    Some(Some(NetBudget { bps, conns }))
}

/// A cell pinging the echo server `n` times with 64-byte messages.
fn pinger(host: &mut Host, (ip, port): ([u8; 4], u16), n: &str) -> u32 {
    let ip = alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
    let port = alloc::format!("{port}");
    spawn(
        host,
        "loopback",
        &[b"ping", port.as_bytes(), n.as_bytes(), ip.as_bytes()],
    )
}

/// Spec `networking`, "Rate held": `ECHOES` echoes of 64 bytes at `BPS`
/// bytes per second each way take at least the time the rate gives the
/// bytes beyond the full bucket's; a cell without a budget beside it is
/// not slowed: it takes less than that, which leaves the host 41 ms for each
/// round trip. A busy one may need more, so one of five rounds is enough: one
/// that was charged would take longer in each. A stream through the card is
/// charged its payload only, never past the tokens it has, and the bucket
/// starts full at its depth: no run can be faster than that bound.
fn the_rate_is_held_through_the_card() {
    const ECHOES: u64 = 70;
    const BPS: u64 = 1024;
    let depth = (BPS / 10).max(1500); // `rhizo_net`'s bucket
    let fastest = (ECHOES * 64 - depth) * 1_000 * MS / BPS; // 2.91 s
    let mut host = Host::new();
    let Some(at) = echo(&mut host) else { return };
    let echoes = alloc::format!("{ECHOES}");
    let mut fast_took = 0;
    for _ in 0..5 {
        let slow = pinger(&mut host, at, &echoes);
        host.set_budgets(slow, budget(BPS, 4), None)
            .expect("a root's budget");
        assert!(host.set_egress(slow, crate::wire::echo_egress()));
        let fast = pinger(&mut host, at, &echoes);
        assert!(host.set_egress(fast, crate::wire::echo_egress()));
        let start = now_ns();
        let (mut slow_at, mut fast_at) = (None, None);
        host.run(|h| {
            let now = now_ns();
            if h.finished(slow).is_some() {
                slow_at.get_or_insert(now);
            }
            if h.finished(fast).is_some() {
                fast_at.get_or_insert(now);
            }
            slow_at.is_some() && fast_at.is_some()
        });
        for id in [slow, fast] {
            assert_eq!(ended(&host, id), (Ending::Exit(0), "pinged\n".into()));
        }
        let (slow_at, fast_at) = (slow_at.unwrap(), fast_at.unwrap());
        assert!(
            slow_at - start >= fastest,
            "budgeted: {} ms, at least {} ms",
            (slow_at - start) / MS,
            fastest / MS
        );
        fast_took = fast_at - start;
        if fast_took < fastest {
            return;
        }
    }
    panic!(
        "without a budget: {} ms, less than {} ms",
        fast_took / MS,
        fastest / MS
    );
}

/// Spec `networking`, "Loopback not charged": a cell with a budget of
/// 1 KiB/s moves 2000 messages of 64 bytes each way over its loopback
/// network (125 s if they were charged) within 20 s.
fn loopback_is_not_charged() {
    let mut host = Host::new();
    let id = spawn(&mut host, "loopback", &[b"pair", b"7100", b"2000"]);
    host.set_budgets(id, budget(1024, 1), None)
        .expect("a root's budget");
    let start = now_ns();
    host.run(|h| h.finished(id).is_some());
    assert_eq!(ended(&host, id), (Ending::Exit(0), "paired\n".into()));
    let took = now_ns() - start;
    assert!(took < 20_000 * MS, "took {} ms", took / MS);
}

/// Runs `host` until cell `id` has printed a line, for at most 10 s.
fn said(host: &mut Host, id: u32) -> alloc::string::String {
    let end = now_ns() + 10_000 * MS;
    host.run_until(end, |h| h.output(id).is_some_and(|o| o.ends_with(b"\n")));
    alloc::string::String::from_utf8_lossy(host.output(id).expect("live")).into_owned()
}

/// Spec `networking`, "Connections held", and spec `cell-hierarchy`,
/// "Children share their parent's budget": with a budget of 2
/// connections a third fails with `ENOBUFS` and succeeds once one is
/// closed; a child without a budget of its own then finds its parent's
/// connections all open.
fn connections_are_held_and_shared_by_children() {
    let mut host = Host::new();
    let Some((ip, port)) = echo(&mut host) else {
        return;
    };
    let at = alloc::format!("{}.{}.{}.{}:{port}", ip[0], ip[1], ip[2], ip[3]);
    let parent = spawn(&mut host, "reach", &[b"conns", b"3", at.as_bytes()]);
    let quota = Quota {
        memory: 32 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota, 1), "a budget");
    host.set_budgets(parent, budget(u64::MAX, 2), None)
        .expect("a root's budget");
    assert!(host.set_egress(parent, crate::wire::echo_egress()));
    assert_eq!(said(&mut host, parent), "CCNC\n");

    let child = spawn(&mut host, "reach", &[b"conns", b"1", at.as_bytes()]);
    let spec = Spec {
        limits: Limits {
            memory: 8 * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 0,
        },
        ..Spec::default()
    };
    host.place(child, parent, spec, 0).expect("placed");
    assert!(host.set_egress(child, crate::wire::echo_egress()));
    assert_eq!(host.tree().owner(child), Some(parent));
    assert_eq!(said(&mut host, child), "N\n");
    for id in [child, parent] {
        assert!(host.kill(id));
    }
}

/// Spec `cell-hierarchy`, "A carved budget that does not fit": a child
/// asking for more than its parent's budget is refused and keeps none of
/// its own; one that fits is carved.
fn a_carved_budget_must_fit() {
    let mut host = Host::new();
    let parent = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 32 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota, 1), "a budget");
    host.set_budgets(parent, budget(MIB, 4), None)
        .expect("a root's budget");
    let child = spawn(&mut host, "idle", &[]);
    let spec = Spec {
        limits: Limits {
            memory: 8 * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 0,
        },
        ..Spec::default()
    };
    host.place(child, parent, spec, 0).expect("placed");
    assert_eq!(
        host.set_budgets(child, budget(2 * MIB, 1), None),
        Err(TreeError::Budget)
    );
    assert_eq!(host.tree().net(child), None);
    assert_eq!(host.tree().owner(child), Some(parent));
    host.set_budgets(child, budget(MIB / 2, 2), None)
        .expect("it fits");
    assert_eq!(host.tree().owner(child), Some(child));
    host.kill_tree(parent, Actor::Host).expect("the host's");
}

/// Spec `networking`, "A budget lowered above a cell that shares it": after
/// each change of the tree, with nothing run between, the sockets charge
/// every cell's budget as the tree has it, and the next deadline is no
/// later than the tree's.
fn the_sockets_follow_every_change() {
    let mut host = Host::new();
    let follows = |host: &Host, what| {
        for n in host.tree().iter() {
            let owner = host.tree().owner(n.id());
            let left = owner.and_then(|o| Some((o, host.tree().own_net(o)?)));
            assert_eq!(crate::cell::charged(n.id()), left, "{what}: {}", n.id());
        }
        let next = host.tree().next_deadline().unwrap_or(u64::MAX);
        assert!(crate::cell::next_deadline() <= next, "{what}: late");
    };
    let spec = |memory, cells| Spec {
        limits: Limits {
            memory,
            cpu_ns: u64::MAX,
            sockets: 0,
            cells,
        },
        on_parent_end: OnParentEnd::Promote,
        ..Spec::default()
    };
    let parent = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 64 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota, 8), "limits");
    let child = spawn(&mut host, "idle", &[]);
    host.place(child, parent, spec(24 * MIB, 2), 0)
        .expect("placed");
    let below = spawn(&mut host, "idle", &[]);
    host.place(below, child, spec(8 * MIB, 0), 0)
        .expect("placed");
    host.set_budgets(child, budget(MIB / 8, 1), None)
        .expect("the first budget");
    follows(&host, "the first budget");
    host.set_budgets(parent, budget(MIB, 4), None)
        .expect("one above");
    follows(&host, "one above");
    let soon = Some(Some((3_600_000 * MS, OnDeadline::Suspend)));
    host.set_budgets(parent, budget(MIB / 4, 2), soon)
        .expect("lowered");
    follows(&host, "lowered above");
    let copy = host.fork(child, 1).expect("fork")[0];
    follows(&host, "a copy");
    let snapshot = host.suspend(child).expect("live");
    follows(&host, "suspended");
    let child = host
        .resume(snapshot, Resume::Lazy, true, true)
        .expect("resume");
    follows(&host, "resumed under another number");
    assert_eq!(host.tree().owner(below), Some(child));
    host.set_budgets(child, Some(None), None).expect("removed");
    follows(&host, "removed between");
    assert!(host.kill(copy));
    assert_eq!(crate::cell::charged(copy), None);
    follows(&host, "an end");
    assert!(host.kill(parent));
    assert_eq!(host.tree().get(child).map(|n| n.parent()), Some(HOST));
    follows(&host, "a promotion");
    host.kill_tree(child, Actor::Host).expect("the host's");
    assert_eq!(crate::cell::charged(below), None);
}

/// Busy-waits until monotonic time `at`.
fn wait_until(at: u64) {
    while now_ns() < at {
        core::hint::spin_loop();
    }
}

/// A stop condition for `run_until`: a deadline is due, asked every 2 ms
/// as the control kernel's loop does (design D4).
fn due(host: &mut Host) -> bool {
    host.ask_by(now_ns() + 2 * MS);
    deadline_due(host)
}

/// Whether a running deadline is due now.
fn deadline_due(host: &Host) -> bool {
    host.tree().next_deadline().is_some_and(|at| now_ns() >= at)
}

/// Spec `cell-hierarchy`, "The clock stops while suspended": a cell with
/// a deadline of 300 ms, suspended after 100 ms for half a second and
/// resumed, is due no earlier than its time left after the resume, and
/// within 50 ms of it.
fn the_deadline_counts_live_time() {
    let mut host = Host::new();
    let id = spawn(&mut host, "idle", &[]);
    let t0 = now_ns();
    host.set_budgets(id, None, Some(Some((300 * MS, OnDeadline::Suspend))))
        .expect("a deadline");
    let t1 = now_ns();
    host.run_until(t0 + 100 * MS, |_| false);
    let ts0 = now_ns();
    let snapshot = host.suspend(id).expect("live");
    let ts1 = now_ns();
    assert!(!deadline_due(&host));
    wait_until(ts1 + 500 * MS);
    assert!(!deadline_due(&host), "no clock runs while it is suspended");
    assert!(host.expired(now_ns()).is_empty());
    let tr0 = now_ns();
    let id = host
        .resume(snapshot, Resume::Lazy, true, true)
        .expect("resume");
    let tr1 = now_ns();
    // It ran between `t1` and `ts0` at least, between `t0` and `ts1` at most.
    let left_min = (300 * MS).saturating_sub(ts1 - t0);
    let left_max = (300 * MS).saturating_sub(ts0 - t1);
    host.run_until(tr1 + left_max + 50 * MS, due);
    let due = now_ns();
    assert!(
        due >= tr0 + left_min,
        "due {} ms early",
        (tr0 + left_min - due) / MS
    );
    assert!(
        due <= tr1 + left_max + 50 * MS,
        "due {} ms late",
        (due - tr1 - left_max) / MS
    );
    assert_eq!(host.expired(due), [(id, OnDeadline::Suspend)]);
    assert!(!deadline_due(&host), "the deadline is removed");
    assert!(host.kill(id));
}

/// Spec `cell-hierarchy`, "Limits changed while suspended": a deadline, a
/// network budget and an egress policy given to a suspended cell hold once
/// it is resumed.
fn budgets_set_while_suspended_hold() {
    let mut host = Host::new();
    let id = spawn(&mut host, "idle", &[]);
    let snapshot = host.suspend(id).expect("live");
    host.set_budgets(id, None, Some(Some((100 * MS, OnDeadline::Suspend))))
        .expect("a deadline");
    let t0 = now_ns();
    let id = host
        .resume(snapshot, Resume::Lazy, true, true)
        .expect("resume");
    host.run_until(t0 + 10_000 * MS, due);
    let at = now_ns();
    assert!(at >= t0 + 100 * MS, "due early");
    assert_eq!(host.expired(at), [(id, OnDeadline::Suspend)]);
    assert!(host.kill(id));

    let Some((ip, port)) = echo(&mut host) else {
        return;
    };
    let at = alloc::format!("{}.{}.{}.{}:{port}", ip[0], ip[1], ip[2], ip[3]);
    let id = spawn(&mut host, "reach", &[b"conns", b"3", at.as_bytes()]);
    let snapshot = host.suspend(id).expect("live");
    host.set_budgets(id, budget(u64::MAX, 2), None)
        .expect("a budget");
    assert!(host.set_egress(id, crate::wire::echo_egress()));
    let id = host
        .resume(snapshot, Resume::Lazy, true, true)
        .expect("resume");
    assert_eq!(said(&mut host, id), "CCNC\n");
    assert!(host.kill(id));
}

/// Spec `cell-hierarchy`, "Suspended at the deadline": the deadline of a
/// cell with a child names that cell alone, its action is applied to the
/// subtree, and it does not come back.
fn the_action_reaches_the_subtree() {
    let mut host = Host::new();
    let parent = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 32 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota, 1), "a budget");
    let child = spawn(&mut host, "idle", &[]);
    let spec = Spec {
        limits: Limits {
            memory: 8 * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 0,
        },
        ..Spec::default()
    };
    host.place(child, parent, spec, 0).expect("placed");
    let t0 = now_ns();
    let deadline = Some(Some((200 * MS, OnDeadline::Suspend)));
    host.set_budgets(parent, None, deadline)
        .expect("a deadline");
    host.set_budgets(child, None, deadline).expect("a deadline");
    host.run_until(t0 + 2_000 * MS, due);
    assert!(now_ns() >= t0 + 200 * MS, "not before its time");
    let expired = host.expired(now_ns());
    assert_eq!(expired, [(parent, OnDeadline::Suspend)], "the outermost");
    let snapshots = host.suspend_tree(parent, Actor::Host).expect("the host's");
    assert_eq!(snapshots.len(), 2, "the whole subtree");
    assert!(!deadline_due(&host));
    assert!(host.expired(u64::MAX).is_empty(), "it does not come back");
}

/// Spec `cell-hierarchy`, "Promotion sheds no limit": a cell promoted at
/// its parent's request gets the time the parent had left, and so does a
/// suspended one whose parent ends, counted from its resume.
fn promoted_cells_keep_the_deadline() {
    let mut host = Host::new();
    let parent = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 32 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota, 2), "a budget");
    let spec = Spec {
        limits: Limits {
            memory: 8 * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 0,
        },
        on_parent_end: OnParentEnd::Promote,
        ..Spec::default()
    };
    let children = [(); 2].map(|()| {
        let child = spawn(&mut host, "idle", &[]);
        host.place(child, parent, spec.clone(), 0).expect("placed");
        child
    });
    let ten_s = 10_000 * MS;
    host.set_budgets(parent, None, Some(Some((ten_s, OnDeadline::Kill))))
        .expect("a deadline");
    host.run_until(now_ns() + 20 * MS, |_| false);
    let left = |host: &Host, id| host.tree().deadline(id, now_ns());

    host.reparent(children[0], HOST, Actor::Cell(parent))
        .expect("promoted");
    let (got, on) = left(&host, children[0]).expect("the parent's");
    assert_eq!(on, OnDeadline::Kill);
    assert!(got < ten_s, "{got}");

    let snapshot = host.suspend(children[1]).expect("suspended");
    let most = left(&host, parent).expect("its own").0;
    assert!(host.kill(parent));
    let got = left(&host, children[1]).expect("the parent's");
    assert!(got.0 <= most && got.1 == OnDeadline::Kill, "{got:?}");
    wait_until(now_ns() + 100 * MS);
    assert_eq!(left(&host, children[1]), Some(got), "its clock is stopped");
    let id = host
        .resume(snapshot, Resume::Lazy, true, false)
        .expect("resumed");
    wait_until(now_ns() + 20 * MS);
    let now = left(&host, id).expect("kept").0;
    assert!(now < got.0 && got.0 - now < 1_000 * MS, "{now} of {got:?}");
    assert!(host.kill(id) && host.kill(children[0]));
}

/// Spec `cell-hierarchy`, "A deadline counts live time": a live copy keeps
/// its source's deadline; a template's clock stops, and its copies start
/// with the time it had left.
fn copies_and_templates_keep_the_time_left() {
    let mut host = Host::new();
    let id = spawn(&mut host, "idle", &[]);
    let ten_s = 10_000 * MS;
    host.set_budgets(id, None, Some(Some((ten_s, OnDeadline::Kill))))
        .expect("a deadline");
    host.run_until(now_ns() + 20 * MS, |_| false);
    let [copy] = host.fork(id, 1).expect("a copy")[..] else {
        panic!("one copy");
    };
    let now = now_ns();
    let (source, copied) = (
        host.tree().deadline(id, now).expect("the source's"),
        host.tree().deadline(copy, now).expect("the copy's"),
    );
    assert_eq!(source, copied, "a live copy keeps the deadline");
    assert!(host.kill(copy));

    assert!(host.freeze(id), "a template");
    let left = host.tree().deadline(id, now_ns()).expect("kept").0;
    wait_until(now_ns() + 100 * MS);
    assert_eq!(
        host.tree().deadline(id, now_ns()).expect("kept").0,
        left,
        "a template's clock stops"
    );
    let copy = host
        .spawn_from_template(id, true, false)
        .expect("a copy of the template");
    let (got, on) = host.tree().deadline(copy, now_ns()).expect("the copy's");
    assert_eq!(on, OnDeadline::Kill);
    assert!(got <= left && left - got < 50 * MS, "{got} of {left} left");
    assert!(host.kill(copy));
}
