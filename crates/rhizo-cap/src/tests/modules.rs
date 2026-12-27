//! Module policies (design D3 of `add-cell-modules`): budget, entries and
//! approver, ordered by what they allow, with their intersection.

use super::MIB;
use crate::limits::MODULE_ENTRIES_MAX;
use crate::modules::{Approver, Budget, Caps, Entry, Policy};
use crate::*;
use proptest::prelude::*;

fn entry(module: &str, version: &str) -> Entry {
    Entry {
        module: Label::new(module.as_bytes()).unwrap(),
        version: Label::new(version.as_bytes()).unwrap(),
        caps: Caps::NONE,
        ask: false,
        egress_granted: false,
        unsigned: false,
    }
}

fn budget(children: u32, memory: u64) -> Budget {
    Budget {
        children,
        memory,
        cpu_ns: 10_000,
        sockets: 16,
    }
}

/// The agent of design D3: four modules in 768 MiB, `python` 3.13,
/// `numpy` 2 capped at 256 MiB, `requests` with approval, `pip-tools`
/// with its egress granted.
fn agent() -> Policy {
    let numpy = Entry {
        caps: Caps {
            memory: 256 * MIB,
            ..Caps::NONE
        },
        ..entry("numpy", "2")
    };
    let requests = Entry {
        ask: true,
        ..entry("requests", "")
    };
    let pip = Entry {
        egress_granted: true,
        ..entry("pip-tools", "")
    };
    Policy::new(
        budget(4, 768 * MIB),
        Approver::Parent,
        &[entry("python", "3.13"), numpy, requests, pip],
    )
    .unwrap()
}

fn with(entries: &[Entry]) -> Policy {
    Policy::new(budget(1, MIB), Approver::Parent, entries).unwrap()
}

/// Version prefixes count whole dot-separated parts.
#[test]
fn module_policy_versions_match_whole_parts() {
    let e = entry("python", "3.1");
    assert!(e.matches(b"python", b"3.1", false));
    assert!(e.matches(b"python", b"3.1.4", false));
    assert!(!e.matches(b"python", b"3.13", false));
    assert!(!e.matches(b"python", b"3", false));
    assert!(!e.matches(b"numpy", b"3.1", false));
    assert!(entry("python", "").matches(b"python", b"2.7", false));
    // Unsigned modules match only entries that allow them.
    assert!(!e.matches(b"python", b"3.1", true));
    let loose = Entry {
        unsigned: true,
        ..entry("python", "3.1")
    };
    assert!(loose.matches(b"python", b"3.1", true));
}

#[test]
fn module_policy_entries_are_bounded() {
    let many = vec![entry("python", ""); MODULE_ENTRIES_MAX + 1];
    assert_eq!(
        Policy::new(Budget::ZERO, Approver::Parent, &many),
        Err(Error::Invalid)
    );
    let p = Policy::new(Budget::ZERO, Approver::Parent, &many[1..]).unwrap();
    assert_eq!(p.entries().len(), MODULE_ENTRIES_MAX);
}

/// Spec `cell-modules`, "Module policy": a child's policy that names a
/// module its parent's lacks, or loosens one of its entries, is not
/// within it.
#[test]
fn module_policy_subset_for_a_child() {
    let parent = agent();
    assert!(parent.within(&parent));
    assert!(Policy::default().within(&parent));
    let child = Policy::new(
        budget(2, 256 * MIB),
        Approver::Parent,
        &[entry("python", "3.13.1"), parent.entries()[1].clone()],
    )
    .unwrap();
    assert!(child.within(&parent));

    let not_within = |e: Entry| !with(&[e]).within(&parent);
    // A module the parent lacks, or a version prefix it does not extend.
    assert!(not_within(entry("pandas", "")));
    assert!(not_within(entry("python", "3")));
    assert!(not_within(entry("python", "3.130")));
    // A cap above the parent's, or none where it has one.
    assert!(not_within(entry("numpy", "2")));
    // `ask` dropped, egress granted or unsigned allowed where it was not.
    assert!(not_within(entry("requests", "")));
    assert!(not_within(Entry {
        egress_granted: true,
        ..entry("python", "3.13")
    }));
    assert!(not_within(Entry {
        unsigned: true,
        ..entry("python", "3.13")
    }));

    // A budget over the parent's in any part.
    for over in [
        Budget {
            children: 5,
            ..parent.budget()
        },
        Budget {
            memory: 768 * MIB + 1,
            ..parent.budget()
        },
        Budget {
            cpu_ns: 10_001,
            ..parent.budget()
        },
        Budget {
            sockets: 17,
            ..parent.budget()
        },
    ] {
        let p = Policy::new(over, Approver::Parent, &[]).unwrap();
        assert!(!p.within(&parent));
    }
}

/// Design D2: the host as approver holds for the whole subtree.
#[test]
fn module_policy_host_approver_sticks() {
    let host = Policy::new(budget(4, 768 * MIB), Approver::Host, agent().entries()).unwrap();
    let parent = Policy::new(budget(4, 768 * MIB), Approver::Parent, agent().entries()).unwrap();
    assert!(!parent.within(&host));
    assert!(host.within(&parent));
    assert_eq!(parent.intersect(&host).unwrap().approver(), Approver::Host);
}

/// Design D3: a snapshot's policy met with what its new parent allows.
#[test]
fn module_policy_intersection() {
    let other = Policy::new(
        budget(8, 512 * MIB),
        Approver::Parent,
        &[
            entry("python", "3.13.2"),
            entry("numpy", ""),
            entry("pandas", ""),
            Entry {
                egress_granted: true,
                ..entry("requests", "")
            },
        ],
    )
    .unwrap();
    let both = agent().intersect(&other).unwrap();
    assert_eq!(both.budget(), budget(4, 512 * MIB));
    assert_eq!(both.approver(), Approver::Parent);
    let names: Vec<(&[u8], &[u8])> = both
        .entries()
        .iter()
        .map(|e| (e.module.as_bytes(), e.version.as_bytes()))
        .collect();
    assert_eq!(
        names,
        [
            (&b"python"[..], &b"3.13.2"[..]),
            (b"numpy", b"2"),
            (b"requests", b""),
        ]
    );
    assert_eq!(both.entries()[1].caps.memory, 256 * MIB);
    assert!(both.entries()[2].ask && !both.entries()[2].egress_granted);
    assert!(both.within(&agent()) && both.within(&other));
}

#[test]
fn module_policy_intersect_fails_cleanly() {
    let (a, b) = (agent(), agent());
    // Each allocation of the intersection in turn fails, until none does.
    for k in 0.. {
        FAIL_IN.with(|f| f.set(Some(k)));
        let r = a.intersect(&b);
        FAIL_IN.with(|f| f.set(None));
        if !FAILED.with(|f| f.replace(false)) {
            assert_eq!(r.unwrap(), a);
            break;
        }
        assert_eq!(r, Err(Error::NoMemory));
    }
}

fn arb_entry() -> impl Strategy<Value = Entry> {
    (
        // Few modules and versions, so that entries often meet.
        prop::sample::select(vec!["python", "numpy"]),
        prop::sample::select(vec!["", "3", "3.1", "3.13", "3.1.4", "2"]),
        prop_oneof![Just(u64::MAX), (1u64..4).prop_map(|m| m * MIB)],
        prop_oneof![Just(u32::MAX), 0u32..4],
        any::<(bool, bool, bool)>(),
    )
        .prop_map(
            |(module, version, memory, sockets, (ask, granted, unsigned))| Entry {
                caps: Caps {
                    memory,
                    cpu_ns: u64::MAX,
                    sockets,
                },
                ask,
                egress_granted: granted,
                unsigned,
                ..entry(module, version)
            },
        )
}

fn arb_policy() -> impl Strategy<Value = Policy> {
    (
        (0u32..4, 0u64..4, 0u64..4, 0u32..4),
        any::<bool>(),
        prop::collection::vec(arb_entry(), 0..5),
    )
        .prop_map(|((children, memory, cpu_ns, sockets), host, entries)| {
            let b = Budget {
                children,
                memory: memory * MIB,
                cpu_ns,
                sockets,
            };
            let approver = if host {
                Approver::Host
            } else {
                Approver::Parent
            };
            Policy::new(b, approver, &entries).unwrap()
        })
}

/// Whether some entry of `wide` allows the add `e` allows, with no fewer
/// approvals and no lower caps: checked on the adds themselves, not
/// through [`Entry::within`].
fn covered(probe: (&[u8], &[u8], bool), e: &Entry, wide: &Policy) -> bool {
    let (module, version, unsigned) = probe;
    wide.entries().iter().any(|w| {
        w.matches(module, version, unsigned)
            && w.caps.memory >= e.caps.memory
            && w.caps.sockets >= e.caps.sockets
            && w.caps.cpu_ns >= e.caps.cpu_ns
            && (e.ask || !w.ask)
            && (w.egress_granted || !e.egress_granted)
    })
}

/// A policy made from `p` by `tweaks`, each narrowing or widening one
/// entry or the budget, so that it is often within `p` and often not.
fn tweaked(p: &Policy, tweaks: &[(u8, u8)]) -> Policy {
    let mut entries = p.entries().to_vec();
    let mut b = p.budget();
    let mut approver = p.approver();
    for &(at, how) in tweaks {
        let Some(e) = entries.get_mut(at as usize % p.entries().len().max(1)) else {
            b.children += 1;
            continue;
        };
        match how % 10 {
            0 => e.ask = !e.ask,
            1 => e.egress_granted = !e.egress_granted,
            2 => e.unsigned = !e.unsigned,
            3 => e.caps.memory = e.caps.memory.saturating_sub(MIB),
            4 => e.caps.memory = e.caps.memory.saturating_add(MIB),
            5 => e.caps.sockets = e.caps.sockets.wrapping_add(1),
            6 => {
                let v = [e.version.as_bytes(), b".4"].concat();
                e.version = Label::new(&v).unwrap();
            }
            7 => e.version = Label::new(b"3").unwrap(),
            8 => b.memory = b.memory.saturating_sub(MIB),
            _ => approver = Approver::Parent,
        }
    }
    Policy::new(b, approver, &entries).unwrap()
}

proptest! {
    /// A child's policy never exceeds its parent's: every add a policy
    /// within another allows, the other allows with no fewer approvals
    /// and no lower caps; the order is transitive, and the intersection is
    /// within both and holds every policy within both.
    #[test]
    fn module_policy_child_never_exceeds_parent(
        random in arb_policy(),
        b in arb_policy(),
        c in arb_policy(),
        tweaks in prop::collection::vec(any::<(u8, u8)>(), 0..3),
        derived in any::<bool>(),
        probes in prop::collection::vec((
            prop::sample::select(vec!["python", "numpy", "pandas"]),
            prop::sample::select(vec!["3", "3.1", "3.13", "3.1.4", "3.1.4.1", "2.0"]),
            any::<bool>(),
        ), 8),
    ) {
        let a = if derived { tweaked(&b, &tweaks) } else { random };
        if a.within(&b) {
            prop_assert!(a.budget().within(&b.budget()));
            prop_assert!(a.approver() == Approver::Host || b.approver() == Approver::Parent);
            for (module, version, unsigned) in &probes {
                let probe = (module.as_bytes(), version.as_bytes(), *unsigned);
                for e in a.entries() {
                    if e.matches(probe.0, probe.1, probe.2) {
                        prop_assert!(covered(probe, e, &b));
                    }
                }
            }
            if b.within(&c) {
                prop_assert!(a.within(&c));
            }
        }
        let ab = a.intersect(&b).unwrap();
        prop_assert!(ab.within(&a) && ab.within(&b));
        prop_assert!(a.within(&a));
        if c.within(&a) && c.within(&b) {
            prop_assert!(c.within(&ab));
        }
        prop_assert!(Policy::default().within(&a));
    }
}

const GIB: u64 = 1 << 30;

fn limits(memory: u64, cells: u32) -> Limits {
    Limits {
        memory,
        cpu_ns: u64::MAX,
        sockets: 4,
        cells,
    }
}

fn spec(l: Limits) -> Spec {
    Spec {
        limits: l,
        ..Spec::default()
    }
}

fn no_use(_: u32) -> Limits {
    Limits::ZERO
}

/// Root agent 1 of 1 GiB and 8 descendants, with design D3's policy: four
/// modules in 768 MiB, 16 sockets.
fn agent_tree() -> Tree {
    let mut t = Tree::new();
    let l = Limits {
        sockets: 64,
        ..limits(GIB, 8)
    };
    t.add_root(1, spec(l), 0).unwrap();
    let p = Policy::new(
        Budget {
            cpu_ns: u64::MAX,
            ..budget(4, 768 * MIB)
        },
        Approver::Parent,
        agent().entries(),
    )
    .unwrap();
    t.set_modules(1, p, Actor::Host, &no_use).unwrap();
    t
}

/// A cell keeps limits as long as it has a module budget to carve from them.
#[test]
fn no_module_budget_without_limits() {
    let mut t = agent_tree();
    let none = Limits::UNLIMITED;
    let set = |t: &mut Tree| t.set_limits(1, none, Actor::Host, &no_use);
    assert_eq!(set(&mut t), Err(Error::Unlimited));
    t.set_modules(1, Policy::EMPTY, Actor::Host, &no_use)
        .unwrap();
    assert_eq!(set(&mut t), Ok(()));
}

/// The module children above a number, as the host's table enters them: no
/// other child, none that ended, and those of one subtree if asked.
#[test]
fn module_children_after_a_number() {
    let mut t = agent_tree();
    let module = || spec(limits(64 * MIB, 0));
    t.add_module(2, 1, module(), Actor::Cell(1)).unwrap();
    t.add_child(3, 1, module(), Actor::Cell(1), &no_use)
        .unwrap();
    t.add_module(4, 1, module(), Actor::Cell(1)).unwrap();
    t.add_module(6, 1, module(), Actor::Cell(1)).unwrap();
    let after = |t: &Tree, id, top| t.modules_after(id, top).collect::<Vec<_>>();
    assert_eq!(after(&t, 0, None), [2, 4, 6]);
    assert_eq!(after(&t, 2, None), [4, 6]);
    assert_eq!(after(&t, 2, Some(1)), [4, 6]);
    assert_eq!(after(&t, 0, Some(3)), []);
    t.end(4, 0, &mut super::fresh()).unwrap();
    assert_eq!(after(&t, 2, None), [6]);
    assert_eq!(after(&t, 6, None), []);
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    /// Spec `cell-modules`, "Channels of modules that ended": what is left of
    /// the module budget, what living modules took and what channels of those
    /// that ended hold add up to the budget, under each number the agent has;
    /// its own memory stays, and a copy has none of those channels.
    #[test]
    fn channels_of_ended_modules_take_from_the_budget(
        ops in prop::collection::vec((0u8..4, 1u64..200), 1..40),
    ) {
        let mut t = agent_tree();
        let (mut agent, mut next) = (1, 10);
        let (mut living, mut rooms) = (Vec::new(), 0);
        for (op, n) in ops {
            next += 1;
            let left = 768 * MIB - rooms - living.iter().map(|m: &(u32, u64)| m.1).sum::<u64>();
            match op {
                0 | 1 => {
                    let memory = n * MIB;
                    let added =
                        t.add_module(next, agent, spec(limits(memory, 0)), Actor::Cell(agent));
                    prop_assert!(added.is_err() || memory <= left);
                    prop_assert!(added.is_ok() || memory > left || living.len() == 4);
                    if added.is_ok() {
                        living.push((next, memory));
                    }
                }
                // One ends, and its channels hold part of what it had.
                2 if !living.is_empty() => {
                    let (id, memory) = living.remove(n as usize % living.len());
                    t.end(id, 0, &mut || 1000).unwrap();
                    rooms += memory * (n % 3) / 2;
                    prop_assert_eq!(t.set_module_rooms(agent, rooms), Ok(()));
                }
                2 => {
                    rooms = 0;
                    prop_assert_eq!(t.set_module_rooms(agent, 0), Ok(()));
                }
                _ => {
                    t.rekey(agent, next).unwrap();
                    agent = next;
                }
            }
            let took: u64 = living.iter().map(|m| m.1).sum();
            prop_assert_eq!(t.module_rooms(agent), rooms);
            prop_assert_eq!(t.modules_left(agent).unwrap().memory, 768 * MIB - rooms - took);
            let (own, aside) = t.own_with_modules(agent).unwrap();
            prop_assert_eq!((own.memory, aside), (256 * MIB, 768 * MIB - took));
            t.check().unwrap();
        }
    }
}

/// Design D3: the module budget is carved from the agent's limits when it
/// is given, module children are carved from it alone, and an ended
/// module gives its part back.
#[test]
fn module_children_carve_from_the_module_budget() {
    let mut t = agent_tree();
    assert_eq!(
        t.own(1).unwrap().memory,
        256 * MIB,
        "the rest is the agent's"
    );
    let module = |mib| spec(limits(mib * MIB, 0));
    t.add_module(2, 1, module(256), Actor::Cell(1)).unwrap();
    t.add_module(3, 1, module(256), Actor::Cell(1)).unwrap();
    assert!(t.get(2).unwrap().is_module());
    let left = t.modules_left(1).unwrap();
    assert_eq!((left.children, left.memory), (2, 256 * MIB));
    assert_eq!(
        t.own(1).unwrap().memory,
        256 * MIB,
        "modules leave it alone"
    );
    assert_eq!(
        t.add_module(4, 1, module(512), Actor::Cell(1)),
        Err(Error::Budget)
    );
    // An ordinary child is carved from the rest of the agent's limits.
    assert_eq!(
        t.add_child(4, 1, spec(limits(512 * MIB, 0)), Actor::Cell(1), &no_use),
        Err(Error::Budget)
    );
    t.add_child(4, 1, spec(limits(128 * MIB, 0)), Actor::Cell(1), &no_use)
        .unwrap();
    assert_eq!(t.modules_left(1).unwrap().memory, 256 * MIB);
    t.add_module(5, 1, module(64), Actor::Cell(1)).unwrap();
    t.add_module(6, 1, module(64), Actor::Cell(1)).unwrap();
    assert_eq!(
        t.add_module(7, 1, module(1), Actor::Cell(1)),
        Err(Error::Budget),
        "four modules at once"
    );
    t.end(2, 0, &mut || 100).unwrap();
    assert_eq!(t.modules_left(1).unwrap().memory, 384 * MIB);
    t.add_module(7, 1, module(1), Actor::Cell(1)).unwrap();
    // A module child's own limits change within what is left.
    assert_eq!(
        t.set_limits(7, limits(400 * MIB, 0), Actor::Cell(1), &no_use),
        Err(Error::Budget)
    );
    t.set_limits(7, limits(384 * MIB, 0), Actor::Cell(1), &no_use)
        .unwrap();
    // The agent keeps room for its whole module budget.
    assert_eq!(
        t.set_limits(
            1,
            Limits {
                sockets: 64,
                ..limits(800 * MIB, 8)
            },
            Actor::Host,
            &no_use
        ),
        Err(Error::Budget)
    );
    assert_eq!(t.check(), Ok(()));
    // No egress beyond the agent's, and no other cell adds to it.
    let wide = Spec {
        egress: Egress::Full,
        ..module(1)
    };
    assert_eq!(t.add_module(8, 1, wide, Actor::Cell(1)), Err(Error::Denied));
    assert_eq!(
        t.add_module(8, 1, module(1), Actor::Cell(4)),
        Err(Error::Denied)
    );
}

/// A module child stays with the agent that added it: no cell moves or
/// promotes it or a cell below it, and none of them is promoted when its
/// parent ends, which would take its reservation out of limits that hold
/// the module budget whole. The host may move it, and then it is a module
/// child no more.
#[test]
fn module_children_stay_with_their_agent() {
    let mut t = agent_tree();
    t.add_child(2, 1, spec(limits(64 * MIB, 2)), Actor::Host, &no_use)
        .unwrap();
    t.add_module(3, 1, spec(limits(64 * MIB, 1)), Actor::Cell(1))
        .unwrap();
    let promote = Spec {
        on_parent_end: OnParentEnd::Promote,
        ..spec(limits(MIB, 0))
    };
    assert_eq!(
        t.add_module(4, 1, promote.clone(), Actor::Cell(1)),
        Err(Error::Denied)
    );
    assert_eq!(
        t.add_child(4, 3, promote, Actor::Host, &no_use),
        Err(Error::Denied)
    );
    t.add_child(4, 3, spec(limits(MIB, 0)), Actor::Host, &no_use)
        .unwrap();
    for id in [3, 4] {
        assert_eq!(
            t.set_on_parent_end(id, OnParentEnd::Promote, Actor::Host),
            Err(Error::Denied)
        );
    }
    let mut fresh = || 100;
    assert_eq!(
        t.reparent(3, 2, Actor::Cell(1), &no_use, 0, &mut fresh),
        Err(Error::Denied)
    );
    assert_eq!(
        t.reparent(4, HOST, Actor::Cell(1), &no_use, 0, &mut fresh),
        Err(Error::Denied)
    );
    t.reparent(4, 1, Actor::Cell(1), &no_use, 0, &mut fresh)
        .unwrap();
    t.reparent(3, 2, Actor::Host, &no_use, 0, &mut fresh)
        .unwrap();
    assert!(!t.get(3).unwrap().is_module());
    assert_eq!(t.modules_left(1).unwrap().memory, 768 * MIB);
    assert_eq!(t.check(), Ok(()));
}

/// Spec `cell-modules`, "Module policy": a cell's policy is within its
/// parent's, and its budget fits its limits.
#[test]
fn module_policy_of_a_child_is_a_subset() {
    let mut t = agent_tree();
    let small = |memory| Budget {
        children: 1,
        memory,
        cpu_ns: 0,
        sockets: 0,
    };
    let wider = Policy::new(small(MIB), Approver::Parent, &[entry("pandas", "")]).unwrap();
    let within = Policy::new(small(MIB), Approver::Parent, &[entry("python", "3.13")]).unwrap();
    let child = |modules: &Policy| Spec {
        modules: modules.clone(),
        ..spec(limits(64 * MIB, 2))
    };
    assert_eq!(
        t.add_child(2, 1, child(&wider), Actor::Cell(1), &no_use),
        Err(Error::Denied)
    );
    t.add_child(2, 1, child(&within), Actor::Cell(1), &no_use)
        .unwrap();
    assert_eq!(t.own(2).unwrap().memory, 63 * MIB);
    assert_eq!(
        t.set_modules(2, wider, Actor::Host, &no_use),
        Err(Error::Denied)
    );
    assert_eq!(
        t.set_modules(2, Policy::default(), Actor::Cell(1), &no_use),
        Err(Error::Denied),
        "the host's to set"
    );
    // The agent's policy must keep holding its child's.
    let python = Policy::new(budget(4, 768 * MIB), Approver::Parent, &[]).unwrap();
    assert_eq!(
        t.set_modules(1, python, Actor::Host, &no_use),
        Err(Error::Denied)
    );
    // A budget past the limits, or with no limits at all.
    let big = Policy::new(small(65 * MIB), Approver::Host, &[]).unwrap();
    assert_eq!(
        t.set_modules(2, big.clone(), Actor::Host, &no_use),
        Err(Error::Budget)
    );
    t.add_root(9, Spec::default(), 0).unwrap();
    assert_eq!(
        t.set_modules(9, big, Actor::Host, &no_use),
        Err(Error::Unlimited)
    );
    // Not below what its modules took.
    let quiet = Limits {
        sockets: 0,
        cpu_ns: 0,
        ..limits(MIB, 0)
    };
    t.add_module(3, 2, spec(quiet), Actor::Cell(2)).unwrap();
    let none = Policy::new(Budget::ZERO, Approver::Host, &[]).unwrap();
    assert_eq!(
        t.set_modules(2, none, Actor::Host, &no_use),
        Err(Error::Budget)
    );
    assert_eq!(t.check(), Ok(()));
}

/// Agent 1 (1 GiB, 64 sockets, 16 descendants) holding policy `p`, and a
/// module child 2 of it with own limits `own` and delegated policy `d`
/// (design D3a): its limits are its own and the slice on top.
fn delegated(p: &Policy, d: &Policy, own: Limits) -> (Tree, Result<(), Error>) {
    let mut t = Tree::new();
    let l = Limits {
        sockets: 64,
        ..limits(GIB, 16)
    };
    t.add_root(1, spec(l), 0).unwrap();
    t.set_modules(1, p.clone(), Actor::Host, &no_use).unwrap();
    let slice = d.budget();
    let module = Spec {
        modules: d.clone(),
        ..spec(Limits {
            memory: own.memory + slice.memory,
            cpu_ns: own.cpu_ns + slice.cpu_ns,
            sockets: own.sockets + slice.sockets,
            cells: own.cells + slice.children,
        })
    };
    let r = t.add_module(2, 1, module, Actor::Cell(1));
    (t, r)
}

/// `p` with budget `b`.
fn with_budget(p: &Policy, b: Budget) -> Policy {
    Policy::new(b, p.approver(), p.entries()).unwrap()
}

proptest! {
    /// A delegated policy never exceeds its delegator's (design D3a): a
    /// delegation is made only when it is within the delegator's policy
    /// and its slice fits what is left of the delegator's budget, refused
    /// for its budget (`Budget`) before its entries (`Denied`); and what
    /// the module then adds, a grandchild of the agent, holds a policy
    /// within the agent's and is carved from the slice alone.
    #[test]
    fn delegation(
        p in arb_policy(),
        big in any::<bool>(),
        random in arb_policy(),
        tweaks in prop::collection::vec(any::<(u8, u8)>(), 0..3),
        derived in any::<bool>(),
        own in (0u64..3, 0u64..3, 0u32..3),
        grandchildren in prop::collection::vec(
            (arb_policy(), prop::collection::vec(any::<(u8, u8)>(), 0..3), any::<bool>(), 0u64..3),
            0..4,
        ),
    ) {
        // A large budget for the agent half the time, and slices of the
        // random policies' small budgets, so that delegations often fit.
        let wide = Budget {
            children: 8,
            memory: 64 * MIB,
            cpu_ns: 64,
            sockets: 16,
        };
        let p = if big { with_budget(&p, wide) } else { p };
        let d = match derived {
            true => with_budget(&tweaked(&p, &tweaks), random.budget()),
            false => random,
        };
        let own = Limits {
            memory: own.0 * MIB,
            cpu_ns: own.1,
            sockets: own.2,
            cells: 0,
        };
        let (mut t, r) = delegated(&p, &d, own);
        let slice = d.budget();
        let charge = Budget {
            children: slice.children + 1,
            memory: own.memory + slice.memory,
            cpu_ns: own.cpu_ns + slice.cpu_ns,
            sockets: own.sockets + slice.sockets,
        };
        let fits = charge.within(&p.budget());
        match r {
            Ok(()) => {
                prop_assert!(fits && (d.is_empty() || d.within(&p)));
                let left = t.modules_left(1).unwrap();
                prop_assert_eq!(left.memory, p.budget().memory - charge.memory);
                prop_assert_eq!(left.children, p.budget().children - charge.children);
            }
            Err(Error::Budget) => prop_assert!(!fits),
            Err(Error::Denied) => prop_assert!(fits && !d.within(&p)),
            Err(e) => prop_assert!(false, "unexpected {:?}", e),
        }
        if r.is_err() {
            prop_assert_eq!(t.modules_left(1).unwrap(), p.budget());
            return Ok(());
        }
        let before = t.modules_left(1).unwrap();
        for (i, (random, tweaks, derived, memory)) in grandchildren.iter().enumerate() {
            let id = 3 + i as u32;
            let g = &match derived {
                true => with_budget(&tweaked(&d, tweaks), Budget::ZERO),
                false => random.clone(),
            };
            let s = Spec {
                modules: g.clone(),
                ..spec(Limits {
                    memory: memory * MIB,
                    cpu_ns: 0,
                    sockets: 0,
                    cells: g.budget().children,
                })
            };
            let s = Spec {
                limits: Limits {
                    memory: s.limits.memory + g.budget().memory,
                    cpu_ns: g.budget().cpu_ns,
                    sockets: g.budget().sockets,
                    ..s.limits
                },
                ..s
            };
            if t.add_module(id, 2, s, Actor::Cell(2)).is_ok() {
                prop_assert!(g.is_empty() || (g.within(&d) && g.within(&p)));
            }
            let used = t.modules_left(2).unwrap();
            prop_assert!(used.within(&slice));
            prop_assert_eq!(t.modules_left(1).unwrap(), before, "the agent's is untouched");
        }
        prop_assert_eq!(t.check(), Ok(()));
    }
}
