//! CPUs with FEAT_CSV2 keep the branch targets of each exception level and
//! address-space tag apart by themselves, so there is no predictor setting
//! to turn on (change `contain-speculation`, design D1); the branch history
//! of many still crosses into the kernel, which the boot reports until the
//! kernel clears it (D6). What each CPU does set is that cells cannot reach
//! the performance counters.

use core::arch::asm;
use rhizo_core::speculation::Missing;

/// EL1 has no barrier to issue: each cell's address-space tag keeps its
/// predictions apart (design D4).
#[inline(always)]
pub fn has_barrier() -> bool {
    false
}

/// Nothing (see [`has_barrier`]).
pub fn barrier() {}

/// Nothing to turn off, for the benchmarks.
#[cfg(feature = "bench-cell")]
pub fn set_barrier(_: bool) {}

/// Whether the CPU has PMUv3 (`ID_AA64DFR0_EL1.PMUVer`).
fn has_pmu() -> bool {
    let dfr0: u64;
    // SAFETY: reading an ID register has no side effects.
    unsafe { asm!("mrs {}, id_aa64dfr0_el1", out(reg) dfr0, options(nomem, nostack)) };
    !matches!((dfr0 >> 8) & 0xf, 0 | 0xf)
}

/// Whether the CPU has activity monitors (`ID_AA64PFR0_EL1.AMU`).
fn has_amu() -> bool {
    let pfr0: u64;
    // SAFETY: reading an ID register has no side effects.
    unsafe { asm!("mrs {}, id_aa64pfr0_el1", out(reg) pfr0, options(nomem, nostack)) };
    (pfr0 >> 44) & 0xf != 0
}

/// Closes the performance counters and activity monitors to cells; returns
/// what this CPU does not show.
/// Once per CPU, before it runs a cell.
pub fn init_cpu() -> Missing {
    if has_pmu() {
        // SAFETY: PMUSERENR_EL0 = 0 makes every EL0 access to the counters
        // trap, whatever the UNKNOWN reset value left; the register exists
        // with PMUv3, and EL1's own use of the counters is unaffected.
        unsafe { asm!("msr pmuserenr_el0, xzr", "isb", options(nomem, nostack)) };
    }
    if has_amu() {
        // SAFETY: as for PMUSERENR_EL0, the activity monitors' own switch
        // (`AMUSERENR_EL0`), which exists with them.
        unsafe { asm!("msr s3_3_c13_c2_3, xzr", "isb", options(nomem, nostack)) };
    }
    let (pfr0, mmfr1): (u64, u64);
    // SAFETY: reading ID registers has no side effects.
    unsafe {
        asm!(
            "mrs {}, id_aa64pfr0_el1",
            "mrs {}, id_aa64mmfr1_el1",
            out(reg) pfr0,
            out(reg) mmfr1,
            options(nomem, nostack)
        );
    }
    Missing::aarch64((pfr0 >> 56) & 0xf, mmfr1 >> 60)
}

/// Whether this CPU is as [`init_cpu`] left it.
#[cfg(feature = "ktest")]
pub fn is_on() -> bool {
    if !has_pmu() {
        return true;
    }
    let open: u64;
    // SAFETY: the register exists with PMUv3; reading it changes nothing.
    unsafe { asm!("mrs {}, pmuserenr_el0", out(reg) open, options(nomem, nostack)) };
    open == 0
}
