//! The predictor barrier between domains (change `contain-speculation`,
//! design D4): each CPU remembers the domain whose cell it ran last, and
//! issues one before it runs a cell of another.

use super::*;
use crate::arch::speculation;

/// The domain whose cell each CPU ran last (0: none yet). Domain numbers
/// are never used again, so one that ended stands for no other.
static LAST: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];

/// Changes of domain on each CPU, counted whether the CPU has a barrier or
/// not: the tests check the rule, which most machines cannot time.
#[cfg(feature = "ktest")]
static CHANGES: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];

/// To call on `cpu` as it gets a cell to run, before anything of the cell
/// is mapped or read, with the cell's domain at that time. A CPU without a
/// barrier has nothing to compare for.
#[inline(always)]
pub(super) fn before(cpu: usize, domain: u32) {
    if (cfg!(feature = "ktest") || speculation::has_barrier())
        && LAST[cpu].load(Ordering::Relaxed) != domain
    {
        changed(cpu, domain);
    }
}

#[cold]
#[inline(never)]
fn changed(cpu: usize, domain: u32) {
    LAST[cpu].store(domain, Ordering::Relaxed);
    #[cfg(feature = "ktest")]
    CHANGES[cpu].fetch_add(1, Ordering::Relaxed);
    speculation::barrier();
}

/// The domain `cpu` ran last, and its changes of domain so far.
#[cfg(feature = "ktest")]
pub fn domain_changes(cpu: usize) -> (u32, u32) {
    let read = |a: &[AtomicU32]| a[cpu].load(Ordering::Relaxed);
    (read(&LAST), read(&CHANGES))
}
