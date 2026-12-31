//! What the kernel does for a cell's requests counts as the cell's CPU time
//! (change `count-answers`). That work is made to last [`MUCH`], and the tests
//! ask for no less: how fast the machine is does not matter.

use super::*;
use crate::cell::{drag_work_for, last_look, now_ns};
use rhizo_cap::modules::{Approver, Budget, Policy};
use rhizo_cap::{Actor, Egress, HOST, Limits, Rights, Spec};
use rhizo_cell::quota::Quota;
use rhizo_control::cell::kernel;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(a_request_is_the_cells_cpu_time, 20),
    ktest_case!(a_child_is_paid_by_the_cell_that_asks_for_it, 20),
    ktest_case!(a_request_counts_against_the_cap, 30),
    ktest_case!(a_request_of_a_cell_that_ends_is_its_domains, 20),
    ktest_case!(an_add_is_paid_by_the_cell_that_asked, 20),
    ktest_case!(a_ready_cell_runs_while_requests_are_answered, 30),
    ktest_case!(a_cell_woken_by_an_ending_one_runs_at_once, 30),
];

const MIB: u64 = 1 << 20;

/// The nanoseconds the kernel's work for a cell lasts at least: far more than
/// the cell runs to ask and to read the answer, on a busy host too.
const MUCH: u64 = 1_000_000_000;

/// Tries at a cell that ends before the work for it does.
const TRIES: usize = 20;

/// Counted, but never used up.
const COUNTED: u64 = 1 << 40;

/// Limits of a root whose CPU time is counted. A test has up to three at
/// once, so 36 MiB of the 109 a kernel with every image in it leaves cells.
const ROOT: Quota = Quota {
    memory: 12 * MIB,
    cpu_ns: 2 * COUNTED,
    sockets: 64,
    ..Quota::DEFAULT
};

/// The place of a child with room for `cells` of its own.
fn below(cells: u32) -> Spec {
    Spec {
        limits: Limits {
            memory: 6 * MIB,
            cpu_ns: COUNTED / 4,
            sockets: 16,
            cells,
        },
        ..Spec::default()
    }
}

/// Spec `cell-hierarchy`, "Requests count as the asker's CPU time": the
/// kernel's work on a cell's requests is in the CPU time of that cell alone,
/// for a channel it gives and for one it refuses, and the cell's limit ends
/// it for that.
fn a_request_is_the_cells_cpu_time() {
    let mut host = Host::new();
    let [id, denied] = [(); 2].map(|()| spawn(&mut host, "asker", &[b"each-wake"]));
    let other = spawn(&mut host, "idle", &[]);
    for cell in [id, denied, other] {
        assert!(host.set_limits(cell, ROOT, 0));
    }
    for (cell, rights) in [(id, kernel::CHANNEL), (denied, kernel::SPAWN)] {
        host.grant_kernel(cell, rights).expect("kernel endpoint");
    }
    host.run(|h| [id, denied, other].iter().all(|&c| h.asleep(c)));
    let used = |h: &mut Host| [id, denied, other].map(|c| h.cpu_ns(c).expect("live"));
    for (at, cell, said) in [(1, denied, &b"answered 13\n"[..]), (0, id, b"answered 0\n")] {
        let mut was = used(&mut host);
        drag_work_for(cell, MUCH);
        assert!(host.wake(cell));
        host.run(|h| h.asleep(cell) && h.has_output(cell));
        assert_eq!(host.output(cell), Some(said));
        let mut now = used(&mut host);
        let took = now[at] - was[at];
        assert!(took >= MUCH, "{took} ns");
        (was[at], now[at]) = (0, 0);
        assert_eq!(now, was, "nobody else pays");
    }

    let few = Quota {
        cpu_ns: host.cpu_ns(id).expect("live") + 2 * MUCH,
        ..ROOT
    };
    assert!(host.set_limits(id, few, 0));
    let mut asked = 0;
    last_look();
    while host.finished(id).is_none() {
        asked += 1;
        assert!(asked < 4, "its requests use up its CPU time");
        host.wake(id);
        host.run(|h| h.asleep(id) || h.finished(id).is_some());
        assert_eq!(last_look().refused, 0, "a channel each time");
    }
    drag_work_for(0, 0);
    assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::OutOfCpu));
    assert!(host.kill(denied) && host.kill(other));
}

/// The same scenario for a child, which is made, runs and ends: its making is
/// in the share of the cell that asked. That one has no CPU time limit, which
/// it could not give the child without.
fn a_child_is_paid_by_the_cell_that_asks_for_it() {
    let mut host = Host::new();
    let id = spawn(&mut host, "asker", &[b"child", b"goes-on"]);
    let room = Quota {
        cpu_ns: u64::MAX,
        ..ROOT
    };
    assert!(host.set_limits(id, room, 1));
    host.grant_kernel(id, kernel::SPAWN)
        .expect("kernel endpoint");
    let capped = keep_weights(&mut host);
    host.run(|h| h.asleep(id) && h.asleep(capped));
    let before = host.charged_ns(id).expect("shared by weight");
    drag_work_for(id, MUCH);
    assert!(host.wake(id));
    let mut ended = Vec::new();
    host.run(|h| {
        ended.extend(h.take_finished());
        !ended.is_empty() && h.asleep(id)
    });
    drag_work_for(0, 0);
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].ending, Ending::Exit(0), "a child ran");
    assert_eq!(host.output(id), Some(&b""[..]), "none refused");
    let charged = host.charged_ns(id).expect("by weight") - before;
    assert!(charged >= MUCH, "{charged} ns");
    assert!(host.kill(id) && host.kill(capped));
}

/// A root whose CPU cap keeps the cells sharing by weight, where what a
/// domain is charged can be read.
fn keep_weights(host: &mut Host) -> u32 {
    let id = spawn(host, "idle", &[]);
    let spec = Spec {
        cpu_max: 900,
        ..below(0)
    };
    host.place(id, HOST, spec, 0).expect("placed");
    id
}

/// The same scenario's cap: past it, a cell whose request is answered stops
/// with all below it, a child within a cap of its own too, until the time is
/// paid; its parent, which did not ask, goes on. The answer comes all the same.
fn a_request_counts_against_the_cap() {
    let mut host = Host::new();
    let parent = spawn(&mut host, "spin", &[]);
    assert!(host.set_limits(parent, ROOT, 4));
    let [id, child] = [(); 2].map(|()| spawn(&mut host, "asker", &[b"each-wake"]));
    let mut capped = Spec {
        cpu_max: 250,
        ..below(1)
    };
    host.adopt(id, parent, capped.clone(), Actor::Host)
        .expect("placed");
    capped.cpu_max = 100;
    capped.limits = Limits {
        memory: 3 * MIB,
        cpu_ns: COUNTED / 16,
        sockets: 4,
        cells: 0,
    };
    host.adopt(child, id, capped, Actor::Host).expect("placed");
    for id in [id, child] {
        host.grant_kernel(id, kernel::CHANNEL)
            .expect("kernel endpoint");
    }
    host.run(|h| h.asleep(id) && h.asleep(child) && !h.cap_holds(id));
    drag_work_for(id, MUCH);
    last_look();
    assert!(host.wake(id));
    host.run(|_| last_look().cells().contains(&id));
    let from = now_ns();
    drag_work_for(0, 0);
    let used = [parent, child].map(|c| host.cpu_ns(c).expect("live"));
    assert!(host.cap_holds(id), "over its cap");
    assert!(!host.cap_holds(parent), "its parent did not ask");
    assert!(host.wake(child));
    host.run(|h| h.cpu_ns(parent) > Some(used[0]));
    assert!(host.cap_holds(child), "held with the one above it");
    assert_eq!(host.cpu_ns(child), Some(used[1]), "within its own cap");
    host.run(|h| h.has_output(id) && h.has_output(child));
    // Of each 100 ms, 25 are paid: 4 s in all, one of them while it worked.
    let held = now_ns() - from;
    assert!(held > 2 * MUCH, "held for {held} ns");
    for id in [child, id] {
        assert_eq!(host.output(id), Some(&b"answered 0\n"[..]), "answered");
        assert!(host.kill(id));
    }
    assert!(host.kill(parent));
}

/// The same requirement: a cell that ends while its request is answered has
/// paid for it: its domain has. The cell ends once it has the answer, which
/// is made before the rest of that work. What it ran itself is taken away:
/// what is left of its domain's time is the work done for it after its end,
/// and nothing if it ended later, which is only tried again.
fn a_request_of_a_cell_that_ends_is_its_domains() {
    if crate::smp::count() < 3 {
        return; // too few CPUs for one that the cell has alone
    }
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    let place = Spec {
        cpus: 0b10, // not the one that answers, which would run it after
        limits: Limits {
            memory: ROOT.memory,
            cpu_ns: ROOT.cpu_ns,
            sockets: ROOT.sockets,
            cells: 4,
        },
        ..Spec::default()
    };
    host.place(root, HOST, place, 0).expect("placed");
    let capped = keep_weights(&mut host);
    host.run(|h| h.asleep(root) && h.asleep(capped));
    let mut charged = 0;
    for _ in 0..TRIES {
        let id = spawn(&mut host, "asker", &[b"goes"]);
        host.adopt(id, root, below(0), Actor::Host).expect("placed");
        host.grant_kernel(id, kernel::CHANNEL)
            .expect("kernel endpoint");
        drag_work_for(id, MUCH);
        last_look();
        let before = host.charged_ns(root).expect("shared by weight");
        let mut answered = false;
        host.run(|h| {
            let look = last_look();
            assert_eq!(look.refused, 0, "a channel was made");
            answered |= look.cells().contains(&id);
            h.finished(id).is_some()
        });
        drag_work_for(0, 0);
        assert!(answered, "its request was looked at");
        let ended = host.take_finished().pop().expect("ended");
        assert_eq!(ended.ending, Ending::Exit(0), "with its answer");
        let all = host.charged_ns(root).expect("by weight") - before;
        charged = all.saturating_sub(ended.cpu_ns);
        if charged >= MUCH {
            break;
        }
    }
    assert!(charged >= MUCH, "{charged} ns");
    assert!(host.kill(capped) && host.kill(root));
}

/// The same requirement: an add that waited for its approver is made at the
/// cost of the cell that asked for it, not of the one that approved it.
fn an_add_is_paid_by_the_cell_that_asked() {
    let mut host = Host::new();
    let parent = spawn(&mut host, "asker", &[b"approver"]);
    let room = Quota {
        memory: 32 * MIB,
        ..ROOT
    };
    assert!(host.set_limits(parent, room, 8));
    let budget = Budget {
        children: 2,
        memory: 8 * MIB,
        cpu_ns: COUNTED / 16,
        sockets: 4,
    };
    let ask = rhizo_cap::modules::Entry {
        ask: true,
        ..modules::entry(b"python", b"3", None)
    };
    let policy =
        || Policy::new(budget, Approver::Parent, core::slice::from_ref(&ask)).expect("a policy");
    host.set_modules(parent, policy()).expect("its policy");
    host.grant_kernel(parent, kernel::SPAWN)
        .expect("kernel endpoint");
    host.run(|h| h.asleep(parent));
    let agent = spawn(&mut host, "asker", &[b"again", b"1000000000"]);
    let mut spec = Spec {
        modules: policy(),
        ..below(4)
    };
    spec.limits.memory = 16 * MIB;
    host.adopt(agent, parent, spec, Actor::Host)
        .expect("under its approver");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    host.load_module(
        echo,
        b"python",
        b"3.13",
        &[0; 64],
        false,
        Egress::None,
        modules::MIN,
    )
    .expect("a module");
    last_look();
    let mut asked = false;
    host.run(|h| {
        asked |= last_look().cells().contains(&agent);
        asked && h.waits(agent)
    });
    drag_work_for(agent, MUCH);
    let used = [agent, parent].map(|c| host.cpu_ns(c).expect("live"));
    assert!(host.wake(parent));
    host.run(|h| {
        h.output(parent)
            .is_some_and(|o| o.windows(6).any(|w| w == b"yes 0\n"))
            && h.asleep(agent)
    });
    drag_work_for(0, 0);
    let [asked, approved] = [(agent, used[0]), (parent, used[1])]
        .map(|(c, before)| host.cpu_ns(c).expect("live") - before);
    assert!(asked >= MUCH && approved < MUCH, "{asked} ns, {approved}");
    assert_eq!(host.output(agent), Some(&b"add 0\n"[..]), "it was made");
    assert!(host.kill(agent) && host.kill(parent));
}

/// Spec `scheduling`, "Cells on every CPU": a cell that another woke before
/// it ended runs on an idle CPU before the other's memory is free.
fn a_cell_woken_by_an_ending_one_runs_at_once() {
    if crate::smp::count() < 2 {
        return; // no other CPU to run it
    }
    let mut host = Host::new();
    // More than one, as another CPU may be looking at that moment.
    for _ in 0..3 {
        let ends = spawn(&mut host, "asker", &[b"farewell"]);
        let told = spawn(&mut host, "asker", &[b"told"]);
        let talk = Rights::SEND | Rights::RECEIVE;
        host.grant_channel(ends, told, talk, b"peer")
            .expect("a channel");
        host.run(|h| h.asleep(ends) && h.waits(told));
        // Less than a second: an idle CPU looks about it then, to report
        // free memory.
        drag_work_for(ends, MUCH / 5);
        assert!(host.wake(ends));
        let mut said = None;
        host.run(|h| {
            if h.finished(ends).is_some() {
                // Its peer gone, it may have ended too.
                let ended = h.finished(told).map(|f| f.output.clone());
                said = ended.or_else(|| h.output(told).map(<[u8]>::to_vec));
            }
            said.is_some()
        });
        assert_eq!(said.as_deref(), Some(&b"told\n"[..]), "it ran meanwhile");
        host.run(|h| h.finished(told).is_some());
    }
    drag_work_for(0, 0);
}

/// Spec `scheduling`, "Cells on every CPU": a cell of another domain, ready
/// as the boot CPU begins to answer a request, runs on an idle CPU before
/// that work ends.
fn a_ready_cell_runs_while_requests_are_answered() {
    if crate::smp::count() < 2 {
        return; // no other CPU to run it
    }
    let mut host = Host::new();
    let asks = spawn(&mut host, "asker", &[b"tells"]);
    let ready = spawn(&mut host, "asker", &[b"told"]);
    let talk = Rights::SEND | Rights::RECEIVE;
    host.grant_channel(asks, ready, talk, b"peer")
        .expect("a channel");
    host.grant_kernel(asks, kernel::CHANNEL)
        .expect("kernel endpoint");
    host.run(|h| h.asleep(asks) && h.waits(ready));
    drag_work_for(asks, MUCH);
    // More than one, as another CPU may run the cell that asks, and then
    // takes the other itself.
    for _ in 0..3 {
        last_look();
        assert!(host.wake(asks));
        let mut said = None;
        host.run(|h| {
            if !last_look().cells().is_empty() {
                said = h.output(ready).map(<[u8]>::to_vec);
            }
            said.is_some()
        });
        assert_eq!(said.as_deref(), Some(&b"told\n"[..]), "it ran meanwhile");
        host.run(|h| h.asleep(asks) && h.waits(ready));
        host.take_output(ready);
    }
    drag_work_for(0, 0);
    assert!(host.kill(asks) && host.kill(ready));
}
