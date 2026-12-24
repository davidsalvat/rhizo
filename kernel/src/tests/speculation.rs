//! What each CPU has on against speculative leaks, the counters cells may
//! not read, and the barrier between domains, by counting (change
//! `contain-speculation`).

use super::*;
use crate::cell::{domain_changes, now_ns};
use rhizo_cap::{Actor, HOST, Limits, Spec};
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(every_cpu_keeps_its_protections_on),
    ktest_case!(a_change_of_domain_takes_one_barrier),
    ktest_case!(one_domain_takes_no_barrier),
    ktest_case!(a_moved_cell_takes_a_barrier_on_every_cpu),
    ktest_case!(a_thread_joining_takes_a_barrier),
];

fn is_on(_: u64) -> u64 {
    arch::speculation::is_on() as u64
}

/// Each CPU has on what it offers, before and after cells ran there; a
/// cell that reads a performance counter is killed.
fn every_cpu_keeps_its_protections_on() {
    let check = |when: &str| {
        assert!(arch::speculation::is_on(), "boot CPU, {when}");
        for cpu in 1..crate::smp::count() {
            crate::smp::post(cpu, is_on, 0);
            assert_eq!(crate::smp::join(cpu), 1, "CPU {cpu}, {when}");
        }
    };
    check("before");
    let mut host = Host::new();
    for _ in 0..2 * crate::smp::count() {
        spawn(&mut host, "abi", &[]);
    }
    let reader = spawn(&mut host, "perfcount", &[]);
    host.run(|_| false);
    assert_eq!(ended(&host, reader).0, Ending::Fault);
    check("after cells");
}

/// Changes of domain on the boot CPU while it steps `n` times.
fn changes_in(host: &mut Host, n: usize) -> u32 {
    let before = domain_changes(0).1;
    for _ in 0..n {
        host.step();
    }
    domain_changes(0).1 - before
}

/// What every CPU ran last, and its changes of domain.
fn every_cpu() -> Vec<(u32, u32)> {
    (0..crate::smp::count()).map(domain_changes).collect()
}

/// Two roots taking turns: one barrier per turn (spec `isolation`, two
/// domains). `step` runs cells on the boot CPU alone, however many there
/// are: only `run` gives the others the scheduler, and it takes it back
/// from them before it returns. So no other CPU can take one of the two.
fn a_change_of_domain_takes_one_barrier() {
    let mut host = Host::new();
    let cells = [(); 2].map(|()| spawn(&mut host, "yielder", &[]));
    host.step();
    assert_eq!(changes_in(&mut host, 20), 20);
    for id in cells {
        assert!(host.kill(id));
    }
}

/// A cell and its fork taking turns, then two that sleep in between: no
/// barrier after the first (spec `isolation`, one domain).
fn one_domain_takes_no_barrier() {
    for program in ["yielder", "sleeper"] {
        let mut host = Host::new();
        let first = spawn(&mut host, program, &[]);
        let second = host.fork(first, 1).expect("fork")[0];
        assert_eq!(host.domain(first), host.domain(second));
        host.step();
        let before = domain_changes(0).1;
        while host.finished(first).is_none() || host.finished(second).is_none() {
            host.step();
        }
        assert_eq!(domain_changes(0).1, before, "{program}");
    }
}

/// Every CPU ran a domain a cell then leaves: each CPU that runs the cell
/// afterwards takes one barrier, by the cell's domain as it enters, not by
/// the one it had when the CPU last ran it (spec `isolation`, moved to
/// another domain).
fn a_moved_cell_takes_a_barrier_on_every_cpu() {
    const MIB: u64 = 1 << 20;
    let cpus = crate::smp::count();
    let mut host = Host::new();
    let root = spawn(&mut host, "spin", &[]);
    let quota = Quota {
        memory: 40 * MIB,
        cpu_ns: u64::MAX - 1,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(root, quota, 2 * cpus as u32));
    let spec = Spec {
        limits: Limits {
            memory: MIB,
            cpu_ns: 1 << 50,
            sockets: 1,
            cells: 0,
        },
        ..Spec::default()
    };
    // As many cells as CPUs, one of which moves.
    let mut cells = alloc::vec![root];
    for _ in 0..cpus {
        let id = spawn(&mut host, "spin", &[]);
        host.adopt(id, root, spec.clone(), Actor::Host)
            .expect("placed");
        cells.push(id);
    }
    let old = host.domain(root).expect("live");
    let everywhere = |old: u32| every_cpu().iter().all(|c| c.0 == old);
    host.run_until(now_ns() + 5_000_000_000, |_| everywhere(old));
    assert!(everywhere(old), "every CPU ran the domain");

    let moved = cells.pop().expect("a child");
    let before = every_cpu();
    host.reparent(moved, HOST, Actor::Host).expect("moved");
    let new = host.domain(moved).expect("live");
    assert_ne!(new, old);
    // Alone, so the CPUs that change domain are those that run it.
    for id in cells.into_iter().rev() {
        assert!(host.kill(id));
    }
    host.run_until(now_ns() + 5_000_000_000, |_| {
        every_cpu().iter().any(|c| c.0 == new)
    });
    let mut ran = 0;
    for (cpu, (was, is)) in before.iter().zip(every_cpu()).enumerate() {
        let entered = is.0 == new;
        assert!(entered || is.0 == old, "CPU {cpu} ran domain {}", is.0);
        assert_eq!(is.1 - was.1, u32::from(entered), "CPU {cpu}");
        ran += u32::from(entered);
    }
    assert!(ran >= 1, "it ran");
    assert!(host.kill(moved));
}

/// Threads of a cell on CPUs that last ran another domain: each CPU takes
/// one barrier (spec `isolation`, threads on several CPUs).
fn a_thread_joining_takes_a_barrier() {
    let mut host = Host::new();
    let id = spawn(&mut host, "parsum", &[b"4", b"24"]);
    let domain = host.domain(id).expect("live");
    let before = every_cpu();
    host.run(|_| false);
    let ended = host.finished(id).expect("ended");
    assert_eq!(ended.ending, Ending::Exit(0));
    for (cpu, (was, is)) in before.iter().zip(every_cpu()).enumerate() {
        let ran = ended.cpus & 1 << cpu != 0;
        let entered = is.0 == domain; // it may find no thread left to run
        assert!(entered || !ran, "CPU {cpu} ran a thread");
        assert_eq!(is.1 - was.1, u32::from(entered), "CPU {cpu}");
    }
    if crate::smp::count() > 1 {
        assert!(ended.cpus.count_ones() > 1, "threads ran on several CPUs");
    }
}
