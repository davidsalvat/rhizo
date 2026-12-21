//! AArch64-specific in-kernel tests.

use rhizo_core::ktest::TestCase;
use rhizo_core::ktest_case;

/// Architecture-specific cases, run after the shared suite.
pub static ALL: &[TestCase] = &[
    ktest_case!(the_baseline_profile_hides_the_cpu_model),
    ktest_case!(device_tree_is_valid),
    ktest_case!(counter_frequency_is_known),
    ktest_case!(e0pd_is_on_where_present),
    ktest_case!(pan_is_on),
    ktest_case!(a_cell_reads_the_counter),
];

/// Where the CPU has FEAT_E0PD, `TCR_EL1.E0PD1` is set: cell accesses to
/// the kernel half fault in constant time (QEMU's `max` CPU has it).
fn e0pd_is_on_where_present() {
    let tcr: u64;
    // SAFETY: reading TCR_EL1 has no side effects.
    unsafe { core::arch::asm!("mrs {}, tcr_el1", out(reg) tcr, options(nomem, nostack)) };
    assert_eq!(super::user::kpti(), super::user::has_e0pd());
    if super::user::kpti() {
        assert_ne!(tcr & (1 << 56), 0, "TCR_EL1.E0PD1 is clear");
    } else {
        use rhizo_hal::Console;
        super::console::BootConsole.write_bytes(b"(no E0PD on this CPU) ");
    }
}

/// PAN is on wherever the CPU has it (QEMU's `max` CPU does), also after
/// cells ran (every exception from EL0 sets it again); the self-check
/// `ktest-user-read` shows it at work.
fn pan_is_on() {
    if !super::user::has_pan() {
        use rhizo_hal::Console;
        super::console::BootConsole.write_bytes(b"(no PAN on this CPU) ");
        return;
    }
    assert!(super::user::pan_on(), "PSTATE.PAN is clear");
}

fn device_tree_is_valid() {
    let dt = super::platform::device_tree();
    let mut regions = 0;
    dt.memory_regions(|_| regions += 1)
        .expect("memory nodes are readable");
    assert!(regions > 0, "the device tree describes no memory");
    assert!(
        super::platform::uart().is_some(),
        "the device tree describes no UART"
    );
}

fn counter_frequency_is_known() {
    assert!(super::timer::frequency() > 0, "CNTFRQ_EL0 is zero");
}

/// A cell reads the CPU's counter directly (`ticks`: `CNTVCT_EL0` and
/// `CNTFRQ_EL0` on AArch64, `rdtsc` on x86_64), without a trap killing it,
/// on whichever CPU it runs (change `add-node-workload`).
fn a_cell_reads_the_counter() {
    crate::tests::run_expected("ticks");
}

/// Under the `baseline` CPU profile a cell reads `MIDR_EL1` as zero;
/// under `host`, as the CPU has it (design D3 of `add-cpu-profile`).
fn the_baseline_profile_hides_the_cpu_model() {
    use rhizo_cell::cpu::Name;
    let midr: u64;
    // SAFETY: reading an ID register at EL1 has no side effect.
    unsafe { core::arch::asm!("mrs {}, midr_el1", out(reg) midr, options(nomem, nostack)) };
    assert_ne!(midr, 0);
    let host = crate::tests::cpu_view(Name::Host).expect("the host profile is kept");
    assert_eq!(host, alloc::format!("midr {midr:x} \n"));
    let baseline = crate::tests::cpu_view(Name::Baseline).expect("the baseline is kept");
    assert_eq!(baseline, "midr 0 \n");
}
