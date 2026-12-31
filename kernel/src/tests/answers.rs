//! What the kernel does for a cell's requests counts as the cell's CPU time
//! (change `count-answers`). That work is made to last [`MUCH`], and the tests
//! ask for no less: how fast the machine is does not matter.

#![allow(dead_code)]
use super::*;
use crate::cell::{drag_work_for, last_look, now_ns};
use rhizo_cap::modules::{Approver, Budget, Policy};
use rhizo_cap::{Actor, Egress, HOST, Limits, Rights, Spec};
use rhizo_cell::quota::Quota;
use rhizo_control::cell::kernel;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[ktest_case!(end_times, 900)];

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

/// Prints, for each kind of work, what cells under a cap had of the CPUs and
/// what the kernel worked meanwhile, in microseconds each 100 ms.
fn work_times() {
    use core::fmt::Write;
    use core::sync::atomic::Ordering::Relaxed;
    use rhizo_cap::{AccelBudget, AccelTerms};
    const FOR: u64 = 3_000_000_000;
    let say = |text: &str| {
        let mut console = rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole);
        let _ = writeln!(console, "\nWORK {text}");
    };
    for kind in ["idle", "spins", "asks", "tells", "kids", "pours", "turns"] {
        for n in [1usize, 4] {
            for cap in [100, 1000] {
                let options = crate::wire::options();
                if kind == "pours" && options.echo.is_none()
                    || kind == "turns" && options.accel.is_none()
                {
                    say(&alloc::format!("{kind} none"));
                    continue;
                }
                let mut host = Host::new();
                if kind == "pours" || kind == "turns" {
                    assert!(host.wire_address(10_000_000_000).is_some(), "an address");
                }
                if kind == "turns" {
                    Host::set_accel_key(rhizo_accel::greet::TEST_KEY);
                    let all = AccelBudget {
                        mem: 64 << 20,
                        kv_host: 0,
                        time: 0,
                        sessions: 8,
                    };
                    host.register_accel(1, &[crate::cell::FAKE_MODEL], all)
                        .expect("registered");
                }
                let egress = crate::wire::echo_egress();
                let ids: Vec<u32> = (0..n)
                    .map(|_| {
                        let to = options.echo.unwrap_or_default();
                        let ip = alloc::format!("{}", u32::from_be_bytes(to.0));
                        let port = alloc::format!("{}", to.1);
                        let id = match kind {
                            "idle" => spawn(&mut host, "idle", &[]),
                            "turns" => spawn(&mut host, "accel", &[b"laps", b"chat"]),
                            _ => spawn(
                                &mut host,
                                "asker",
                                &[b"work", kind.as_bytes(), ip.as_bytes(), port.as_bytes()],
                            ),
                        };
                        let place = Spec {
                            cpu_max: cap,
                            egress: if kind == "pours" {
                                egress.clone()
                            } else {
                                Egress::None
                            },
                            limits: Limits {
                                memory: 20 * MIB,
                                cpu_ns: u64::MAX,
                                sockets: 64,
                                cells: 4,
                            },
                            ..Spec::default()
                        };
                        host.place(id, HOST, place, 0).expect("placed");
                        if kind == "turns" {
                            let terms = AccelTerms {
                                models: 1,
                                budget: AccelBudget {
                                    mem: 8 << 20,
                                    kv_host: 0,
                                    time: 0,
                                    sessions: 1,
                                },
                            };
                            host.grant_accel(id, 1, Rights::INFER, terms, b"chat")
                                .expect("a handle");
                        } else if kind != "idle" {
                            host.grant_kernel(id, kernel::SPAWN).expect("an endpoint");
                        }
                        id
                    })
                    .collect();
                let capped = keep_weights(&mut host);
                host.run_until(now_ns() + 10_000_000_000, |h| {
                    ids.iter()
                        .all(|&id| h.asleep(id) || kind == "turns" && h.has_output(id))
                });
                for &id in &ids {
                    host.wake(id);
                }
                host.run_until(now_ns() + 500_000_000, |_| false);
                let charged = |h: &mut Host| -> u64 {
                    ids.iter().map(|&id| h.charged_ns(id).unwrap_or(0)).sum()
                };
                let read = || {
                    crate::cell::WORK
                        .each_ref()
                        .map(|w| [w[0].load(Relaxed), w[1].load(Relaxed)])
                };
                let (from, had, was) = (now_ns(), charged(&mut host), read());
                host.run_until(from + FOR, |h| {
                    h.take_finished();
                    false
                });
                let (now, has, is) = (now_ns(), charged(&mut host), read());
                let part = |ns: u64| ns / ((now - from) / 100_000);
                let mut text = alloc::format!("{kind} {n} cap {cap} had {}", part(has - had));
                for (name, at) in ["wire", "link", "turns", "notices", "ends", "freed"]
                    .iter()
                    .zip(0..)
                {
                    let ns = part(is[at][0] - was[at][0]);
                    let _ = write!(
                        text,
                        " {name} {ns} x{}",
                        part(1000 * (is[at][1] - was[at][1]))
                    );
                }
                say(&text);
                for id in ids {
                    host.kill(id);
                }
                host.kill(capped);
            }
        }
    }
}

/// Prints the longest work at one end, in microseconds.
fn end_times() {
    use core::fmt::Write;
    use core::sync::atomic::Ordering::Relaxed;
    let clear = || {
        crate::cell::WORK
            .iter()
            .for_each(|w| w[1].store(0, Relaxed))
    };
    let say = |text: &str| {
        let ends = crate::cell::WORK[4][1].load(Relaxed) / 1000;
        let freed = crate::cell::WORK[5][1].load(Relaxed) / 1000;
        let mut console = rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole);
        let _ = writeln!(console, "\nWORK {text}: ends {ends} freed {freed}");
    };
    for round in 0..3 {
        for (weigh, n) in [
            (false, 40u32),
            (false, 160),
            (true, 40),
            (true, 160),
            (false, 480),
        ] {
            let mut host = Host::new();
            let capped = if weigh {
                Some(keep_weights(&mut host))
            } else {
                None
            };
            let top = spawn(&mut host, "exit3", &[]);
            let room = Quota {
                memory: 120 * MIB,
                cpu_ns: u64::MAX,
                ..ROOT
            };
            let small = Spec {
                limits: Limits {
                    memory: 120 * MIB / u64::from(n + 4),
                    cpu_ns: u64::MAX,
                    sockets: 0,
                    cells: 0,
                },
                on_parent_end: rhizo_cap::OnParentEnd::Promote,
                ..Spec::default()
            };
            assert!(host.set_limits(top, room, n));
            let mut placed = 0;
            for _ in 0..n {
                let id = spawn(&mut host, "idle", &[]);
                match host.adopt(id, top, small.clone(), Actor::Host) {
                    Ok(_) => placed += 1,
                    Err(_) => {
                        host.kill(id);
                        break;
                    }
                }
            }
            clear();
            host.run_until(now_ns() + 3_000_000_000, |h| h.finished(top).is_some());
            say(&alloc::format!(
                "kept {placed} weights {weigh} round {round}"
            ));
            let ids: Vec<u32> = host.tree().iter().map(|n| n.id()).collect();
            for id in ids {
                host.kill(id);
            }
            let _ = capped;
        }
        for (how, kib) in [
            ("pages", 16384u32),
            ("pages", 65536),
            ("keeps", 16384),
            ("keeps", 65536),
            ("small", 16000),
            ("small", 64000),
        ] {
            let mut host = Host::new();
            let arg = alloc::format!("{how}:{kib}");
            let args: Vec<&[u8]> = if how == "small" {
                (0..kib / 1000).map(|_| &b"pages:1000"[..]).collect()
            } else {
                alloc::vec![arg.as_bytes()]
            };
            let id = spawn(&mut host, "asks", &args);
            let room = Quota {
                memory: 80 * MIB,
                cpu_ns: u64::MAX,
                ..ROOT
            };
            assert!(host.set_limits(id, room, 0));
            host.run(|h| h.asleep(id));
            host.wake(id);
            host.run(|h| h.asleep(id) && h.output(id).is_some_and(|o| o.ends_with(b"done\n")));
            clear();
            host.wake(id);
            host.run(|h| h.finished(id).is_some());
            say(&alloc::format!("memory {how} {kib} KiB round {round}"));
        }
    }
}
