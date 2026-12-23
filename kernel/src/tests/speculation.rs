//! What each CPU has on against speculative leaks, and the counters cells
//! may not read (change `contain-speculation`).

use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[ktest_case!(every_cpu_keeps_its_protections_on)];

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
