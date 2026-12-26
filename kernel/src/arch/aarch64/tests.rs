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
    ktest_case!(every_cpu_runs_on_the_kernel_s_state),
    ktest_case!(a_cell_reads_the_counter),
    ktest_case!(clearing_the_history_changes_no_cell),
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

/// Spec `isolation`, "CPU state is the kernel's own": on every CPU
/// `SCTLR_EL1` holds the bits the kernel sets and no other, and so does
/// `MDSCR_EL1`: no step nor breakpoint is on.
fn every_cpu_runs_on_the_kernel_s_state() {
    assert_eq!(sctlr(0), sctlr_wanted(), "CPU 0");
    for cpu in 1..crate::smp::count() {
        crate::smp::post(cpu, sctlr, 0);
        assert_eq!(crate::smp::join(cpu), sctlr_wanted(), "CPU {cpu}");
    }
}

fn sctlr(_: u64) -> u64 {
    let v: u64;
    let mdscr: u64;
    // SAFETY: reading SCTLR_EL1 and MDSCR_EL1 has no side effects.
    unsafe {
        core::arch::asm!("mrs {}, sctlr_el1", "mrs {}, mdscr_el1", out(reg) v,
                         out(reg) mdscr, options(nomem, nostack));
    }
    assert_eq!(mdscr, 1 << 12, "MDSCR_EL1: TDCC alone");
    v
}

/// SPAN is clear where the CPU has PAN.
fn sctlr_wanted() -> u64 {
    super::boot::SCTLR & !(u64::from(super::user::has_pan()) << 23)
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

/// Cells make system calls, fault, check their registers, fork and take
/// turns the same with the branch history cleared either way on every
/// entry, on every CPU, and with it left alone (spec `isolation`, branch
/// history cleared on entry). QEMU's emulated CPU needs no clearing, so
/// it is forced.
fn clearing_the_history_changes_no_cell() {
    use super::speculation::{force_history, this_cpu};
    use rhizo_core::speculation::History;
    use rhizo_hal::Console;

    /// On the CPU it runs on; returns its vector table.
    fn force(way: u64) -> u64 {
        force_history(match way {
            0 => None,
            1 => Some(History::Instruction),
            _ => Some(History::Loop {
                turns: 132,
                sb: way == 3,
            }),
        });
        let table: u64;
        // SAFETY: reading VBAR_EL1 has no side effects.
        unsafe { core::arch::asm!("mrs {}, vbar_el1", out(reg) table, options(nomem, nostack)) };
        table
    }

    let mut tables = alloc::vec::Vec::new();
    for way in [3, 2, 1, 0] {
        if way == 3 && this_cpu().sb == 0 {
            super::console::BootConsole.write_bytes(b"(no SB: that ending not run) ");
            continue;
        }
        let table = force(way);
        for cpu in 1..crate::smp::count() {
            crate::smp::post(cpu, force, way);
            assert_eq!(crate::smp::join(cpu), table, "CPU {cpu}");
        }
        // What a CPU needs may be one of the ways forced before.
        if way != 0 || this_cpu().history() == History::Apart {
            assert!(!tables.contains(&table), "each way has its own vectors");
        }
        tables.push(table);
        for program in ["abi", "fault_null", "registers", "sleeper", "threads"] {
            crate::tests::run_expected(program);
        }
        let mut host = crate::cell::Host::new();
        let first = host
            .spawn(crate::cell::test_image("forkme"), &[b"forkme"], true, true)
            .expect("spawn");
        while host.output(first) != Some(b"ready\n") {
            host.step();
        }
        let forks = host.fork(first, 3).expect("fork");
        host.run(|_| false);
        for id in forks {
            let f = host.finished(id).expect("ended");
            assert_eq!(f.ending, crate::cell::Ending::Exit(0));
            assert_eq!(f.output, b"own ok\n");
        }
    }
}
