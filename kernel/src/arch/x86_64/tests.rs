//! x86_64-specific in-kernel tests.

use rhizo_core::ktest::TestCase;
use rhizo_core::ktest_case;

/// Architecture-specific cases, run after the shared suite.
pub static ALL: &[TestCase] = &[
    ktest_case!(the_baseline_profile_masks_cpuid),
    ktest_case!(pvh_start_info_is_valid),
    ktest_case!(kpti_leaves_cells_only_the_entry_pages),
    ktest_case!(user_guards_are_on),
    ktest_case!(no_cpu_has_a_local_descriptor_table),
    ktest_case!(every_cpu_runs_on_the_kernel_s_state),
    ktest_case!(bus_locks_of_cells_are_trapped),
    ktest_case!(rare_bus_locks_cost_a_cell_little),
    ktest_case!(a_cell_reads_the_counter),
    ktest_case!(the_timer_is_never_periodic_with_a_short_count),
    ktest_case!(the_clock_runs_at_the_apic_timer_s_rate),
    ktest_case!(the_x87_scrub_follows_the_cpu),
    ktest_case!(x87_pointers_never_survive_a_load),
    ktest_case!(clearing_the_buffers_changes_no_cell),
];

/// Each operation of a cell that locks the bus is trapped once, on a CPU
/// that can, and changes nothing the cell sees: with KPTI and without, in
/// one thread and in two on several CPUs at once, and in a cell that steps
/// itself. No cell makes more than one a millisecond, stepped or not. Other cells are never trapped, and the time counts against the
/// cell (spec `isolation`, bus locks).
fn bus_locks_of_cells_are_trapped() {
    use super::user::{BUS_LOCKS, set_kpti};
    use crate::cell::{Ending, Host, now_ns, test_image};
    use core::sync::atomic::Ordering::Relaxed;

    let traps = super::cpu::debug_control() != 0;
    let spawn = |host: &mut Host, args: &[&[u8]]| {
        let image = test_image(core::str::from_utf8(args[0]).expect("a name"));
        host.spawn(image, args, true, true).expect("spawn")
    };
    for kpti in [false, true] {
        set_kpti(kpti);
        let before = BUS_LOCKS.load(Relaxed);
        for program in ["abi", "threads", "registers", "faults"] {
            crate::tests::run_expected(program);
        }
        assert_eq!(BUS_LOCKS.load(Relaxed), before, "a program locked the bus");
        for (args, locks) in [
            (&[&b"faults"[..], b"bus_locks", b"40"][..], 2 * 40),
            (&[b"faults", b"step_bus_lock", b"40"], 40),
        ] {
            let before = BUS_LOCKS.load(Relaxed);
            let mut host = Host::new();
            let id = spawn(&mut host, args);
            let start = now_ns();
            host.run(|_| false);
            let took = now_ns() - start;
            let end = host.finished(id).expect("ended");
            assert_eq!(
                (end.ending, &*end.output),
                (Ending::Exit(0), &b"bus locks ok\n"[..])
            );
            let trapped = BUS_LOCKS.load(Relaxed) - before;
            assert_eq!(trapped, if traps { locks } else { 0 }, "kpti {kpti}");
            // The first is free.
            let least = trapped.saturating_sub(1) * 1_000_000;
            assert!(took >= least, "{locks} in {took} ns");
        }
    }
    let mut host = Host::new();
    let id = spawn(&mut host, &[b"faults", b"bus_locks", b"1000000000"]);
    let quota = rhizo_cell::quota::Quota {
        // Its rests are no CPU time: it takes many times this long.
        cpu_ns: 2_000_000,
        ..rhizo_cell::quota::Quota::NONE
    };
    assert!(host.set_quota(id, quota));
    let other = spawn(&mut host, &[b"chatter", b"c"]);
    host.run(|_| false);
    assert_eq!(host.finished(id).expect("ended").ending, Ending::OutOfCpu);
    assert_eq!(host.finished(other).expect("ended").ending, Ending::Exit(0));
}

/// A cell that locks the bus every two milliseconds goes on at once after
/// each, beside a cell that never stops too: it does not rest, however busy
/// the host, nor lose its turn (design D3 of `trap-bus-locks`). The cell
/// times its locks where the CPU traps them. Elsewhere the kernel has no part
/// in what they take: QEMU stops every vCPU for each.
fn rare_bus_locks_cost_a_cell_little() {
    use crate::cell::{Ending, Host, RESTED, test_image};
    use core::sync::atomic::Ordering::Relaxed;
    let rested = RESTED.load(Relaxed);
    let mut host = Host::new();
    let spin = host.spawn(test_image("spin"), &[b"spin"], false, false);
    let spin = spin.expect("spawn");
    let traps = super::cpu::debug_control() != 0;
    let timed: &[u8] = if traps { b"timed" } else { b"untimed" };
    let args = [b"faults", &b"few_bus_locks"[..], timed];
    let id = host.spawn(test_image("faults"), &args, true, true);
    let id = id.expect("spawn");
    host.run(|h| h.finished(id).is_some());
    let end = host.finished(id).expect("ended");
    assert_eq!(
        (end.ending, &*end.output),
        (Ending::Exit(0), &b"bus locks ok\n"[..])
    );
    assert_eq!(RESTED.load(Relaxed), rested, "it rested");
    assert!(host.kill(spin));
}

/// With the clearing forced, every return to a cell clears the CPU's
/// buffers once, through either instruction and with KPTI and without, and
/// so does every halt; with it off, none does. Cells behave the same (spec
/// `isolation`, CPU buffers cleared before a cell runs).
fn clearing_the_buffers_changes_no_cell() {
    use super::{cpu, speculation, user};
    use core::sync::atomic::Ordering;

    /// Every CPU's clearings on the two returns, and what ended each run.
    fn counts() -> alloc::vec::Vec<([u64; 2], [u64; 3])> {
        (0..crate::smp::count())
            .map(|n| {
                let [sysret, iret, _] = cpu::cleared(n);
                let ends = user::ENTERED[n]
                    .each_ref()
                    .map(|n| n.load(Ordering::Relaxed));
                ([sysret, iret], ends)
            })
            .collect()
    }
    fn halt(_: u64) -> u64 {
        let before = cpu::cleared(cpu::index())[2];
        crate::cell::timed_wait(1000);
        cpu::cleared(cpu::index())[2] - before
    }

    for (clearing, kpti) in [(true, true), (true, false), (false, false), (false, true)] {
        user::set_kpti(kpti);
        user::set_clearing(clearing);
        let before = counts();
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
        let spinners = [(); 2].map(|()| {
            host.spawn(
                crate::cell::test_image("spin"),
                &[b"spin", b"20"],
                true,
                true,
            )
            .expect("spawn")
        });
        host.run(|_| false);
        for id in forks {
            let f = host.finished(id).expect("ended");
            assert_eq!(f.ending, crate::cell::Ending::Exit(0));
            assert_eq!(f.output, b"own ok\n");
        }
        for id in spinners {
            assert!(host.finished(id).is_some());
        }
        drop(host);
        let (mut cleared, mut ended) = ([0; 2], [0; 3]);
        for (cpu, (after, before)) in counts().iter().zip(&before).enumerate() {
            let c = [0, 1].map(|i| after.0[i] - before.0[i]);
            let e = [0, 1, 2].map(|i| after.1[i] - before.1[i]);
            let entries: u64 = e.iter().sum();
            let expected = if clearing { entries } else { 0 };
            assert_eq!(c[0] + c[1], expected, "CPU {cpu}, KPTI {kpti}");
            cleared = [0, 1].map(|i| cleared[i] + c[i]);
            ended = [0, 1, 2].map(|i| ended[i] + e[i]);
        }
        assert!(ended.iter().all(|&n| n > 0), "every way out: {ended:?}");
        assert!(cleared.iter().all(|&n| (n > 0) == clearing), "{cleared:?}");
        assert_eq!(halt(0), clearing as u64);
        for cpu in 1..crate::smp::count() {
            crate::smp::post(cpu, halt, 0);
            assert_eq!(crate::smp::join(cpu), clearing as u64, "CPU {cpu}");
        }
    }
    user::set_clearing(speculation::clears());
}

/// The x87 pointers are scrubbed before each load exactly on AMD and Hygon
/// CPUs without `XSAVEERPTR` and under QEMU's emulation (design D1 of
/// `scrub-x87-pointers`); the test says which case ran, as only those CPUs
/// take the scrub's path.
fn the_x87_scrub_follows_the_cpu() {
    use core::arch::x86_64::__cpuid;
    use rhizo_hal::Console;
    let v = __cpuid(0);
    let mut vendor = [0u8; 12];
    for (i, word) in [v.ebx, v.edx, v.ecx].into_iter().enumerate() {
        vendor[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    let amd = &vendor == b"AuthenticAMD" || &vendor == b"HygonGenuine";
    let errptr = __cpuid(0x8000_0000).eax >= 0x8000_0008 && __cpuid(0x8000_0008).ebx & 4 != 0;
    let h = __cpuid(0x4000_0000);
    let mut hv = [0u8; 12];
    for (i, word) in [h.ebx, h.ecx, h.edx].into_iter().enumerate() {
        hv[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    let tcg = __cpuid(1).ecx >> 31 == 1 && &hv == b"TCGTCGTCGTCG";
    assert_eq!(super::user::fp_scrubs(), (amd && !errptr) || tcg);
    let note: &[u8] = if super::user::fp_scrubs() {
        b"(x87 scrub on) "
    } else {
        b"(x87 scrub off) "
    };
    super::console::BootConsole.write_bytes(note);
}

/// The x87 environment (`FNSTENV`, 32-bit format): the low halves of the
/// last instruction's address (word 3) and of its operand's (word 5).
fn x87_env() -> [u32; 7] {
    let mut env = [0u32; 7];
    // SAFETY: `env` is 28 writable bytes; the caller cleared CR0.TS (through
    // `fp_trap`). `FNSTENV` only masks x87 exceptions, which the caller's
    // `fp_load` puts back.
    unsafe { core::arch::asm!("fnstenv [{}]", in(reg) &mut env, options(nostack)) };
    env
}

/// The x87 instruction and data pointers an x87 load leaves do not survive
/// loading another thread's FP/SIMD state, as a cell would read them next
/// (design D4 of `scrub-x87-pointers`). Where `FXRSTOR` restores them from
/// the image (Intel, Zen 2 and later) this holds without the scrub; on AMD
/// CPUs without `XSAVEERPTR` and under QEMU's emulation, which keeps them
/// whatever the image holds, only the scrub makes it hold.
/// A pointer the CPU does not record (FDP on Intel CPUs with
/// `FDP_EXCPTN_ONLY`) is not checked.
fn x87_pointers_never_survive_a_load() {
    use rhizo_cell::FpState;
    use rhizo_cell::elf::Machine;
    use rhizo_hal::Console;
    static MARK: u32 = 7;
    let mut saved = FpState::default();
    super::user::fp_save(&mut saved);
    // `fp_save` and `fp_load` leave FP/SIMD trapping as they found it
    // (change `lazy-fp-switch`): the x87 instructions below need it off,
    // and it goes back as it was at the end.
    let trapping = super::user::fp_trapping();
    super::user::fp_trap(false);
    let ip: u64;
    // SAFETY: CR0.TS is clear (`fp_trap`) and the x87 stack holds what
    // `saved` keeps; `MARK` is a kernel static. `fninit` leaves no pending
    // exception and an empty stack, so the load cannot fault.
    unsafe {
        core::arch::asm!(
            "fninit",
            "lea {ip}, [rip + 2f]",
            "2: fild dword ptr [{mark}]",
            ip = out(reg) ip,
            mark = in(reg) &MARK,
            options(nostack, readonly)
        )
    };
    let marked = x87_env();
    let mark = &MARK as *const u32 as u64;
    let (fip, fdp) = (marked[3] == ip as u32, marked[5] == mark as u32);
    super::user::fp_load(&FpState::initial(Machine::X86_64));
    let after = x87_env();
    super::user::fp_load(&saved);
    super::user::fp_trap(trapping);
    if !fip && !fdp {
        super::console::BootConsole.write_bytes(b"(x87 pointers not recorded) ");
        return;
    }
    assert!(
        !fip || after[3] != ip as u32,
        "x87 instruction pointer kept: {ip:#x}"
    );
    assert!(
        !fdp || after[5] != mark as u32,
        "x87 data pointer kept: {mark:#x}"
    );
}

/// The TSC's conversion to time, however it was found (KVM's clock, CPUID,
/// the PIT or 10 ms of the APIC timer), agrees within 0.05% with 50 ms of
/// the local APIC timer, which counts at 1 GHz on KVM and QEMU (change
/// `fix-tcg-clock-rate`): under emulation the calibration made cells'
/// clocks 0.3 to 1.5% slow, up to a second per 65 s model call.
fn the_clock_runs_at_the_apic_timer_s_rate() {
    let hz = super::irq::tsc_hz_over(50_000_000).expect("the APIC timer runs");
    let second = super::timer::cycles_to_ns(hz).expect("the TSC frequency is known");
    assert!(
        second.abs_diff(1_000_000_000) < 500_000,
        "one second of the APIC timer reads as {second} ns ({hz} TSC cycles)"
    );
}

/// With KPTI (on for every in-kernel test), the kernel half of a cell's
/// tables maps the entry code and nothing of the kernel's memory: not the
/// direct map, not the heap, not the kernel's data or its page tables.
fn kpti_leaves_cells_only_the_entry_pages() {
    use crate::memory::{self, DirectMap};
    assert!(super::user::kpti(), "the test build turns KPTI on");
    let half = super::user::cell_kernel_half();
    let mapped = |virt: u64| half.translate(&DirectMap, virt).is_some();
    unsafe extern "C" {
        fn rhizo_syscall_entry_kpti();
    }
    let entry = rhizo_syscall_entry_kpti as *const () as u64;
    assert!(mapped(entry), "the system-call entry with KPTI is mapped");
    assert!(
        half.translate(&DirectMap, entry)
            .unwrap()
            .flags
            .is_executable(),
        "and executable"
    );
    use core::sync::atomic::AtomicU64;
    static PROBE: AtomicU64 = AtomicU64::new(1);
    let data = alloc::boxed::Box::new(0u64);
    for (what, virt) in [
        ("the direct map", DirectMap::virt(0x10_0000)),
        (
            "the kernel's tables",
            DirectMap::virt(memory::kernel_tables().root()),
        ),
        ("the heap", &*data as *const u64 as u64),
        (
            "kernel code",
            kpti_leaves_cells_only_the_entry_pages as *const () as u64,
        ),
        ("kernel data", &PROBE as *const AtomicU64 as u64),
    ] {
        assert!(!mapped(virt), "{what} ({virt:#x}) is mapped for cells");
    }
}

/// SMEP and SMAP are on wherever the CPU has them (QEMU's `max` CPU has
/// both); the self-checks `ktest-user-read` and `ktest-user-exec` show them
/// at work.
fn user_guards_are_on() {
    let guards = super::user::user_guards();
    assert_eq!(super::user::user_guards_on(), guards);
    if guards >> 20 != 0b11 {
        use rhizo_hal::Console;
        super::console::BootConsole.write_bytes(b"(SMEP or SMAP missing on this CPU) ");
    }
}

/// Whether this CPU can read a descriptor through its LDTR, which holds 0.
fn has_a_local_table(_: u64) -> u64 {
    let (selector, readable): (u32, u8);
    // SAFETY: reads LDTR, and asks for the first descriptor of its table:
    // without a table that only clears ZF. With the one a CPU starts with
    // it reads address 0, which no kernel mapping has: the fault fails the
    // test.
    unsafe {
        core::arch::asm!(
            "sldt {:e}", "verr {:x}", "setz {}",
            out(reg) selector, in(reg) 4u32, out(reg_byte) readable,
        );
    }
    assert_eq!(selector, 0, "LDTR");
    u64::from(readable)
}

/// Spec `isolation`, "CPU state is the kernel's own": on every CPU, CR0, CR4
/// and EFER hold the bits the kernel sets and no other, and no entry but
/// the kernel's is open.
fn every_cpu_runs_on_the_kernel_s_state() {
    every_cpu(own_state);
}

fn own_state(_: u64) -> u64 {
    use super::cpu::{CR0, CR4, EFER, EFER_BITS, rdmsr};
    const LMA: u64 = 1 << 10; // set by the CPU: long mode is active
    const TS: u64 = 1 << 3;
    const PCIDE: u64 = 1 << 17;
    let (cr0, cr4): (u64, u64);
    // SAFETY: reading control registers has no side effects.
    unsafe { core::arch::asm!("mov {}, cr0", "mov {}, cr4", out(reg) cr0, out(reg) cr4) };
    assert_eq!(cr0 & !TS, u64::from(CR0), "CR0");
    let guards = super::user::user_guards();
    assert_eq!(cr4 & !PCIDE, u64::from(CR4) | guards, "CR4");
    // SAFETY: EFER exists on every CPU with long mode.
    let efer = unsafe { rdmsr(EFER) };
    let auto_ibrs = super::speculation::auto_ibrs();
    assert_eq!(efer, u64::from(EFER_BITS) | LMA | auto_ibrs, "EFER");
    // SAFETY: DEBUGCTL exists on every CPU with long mode.
    let debug = unsafe { rdmsr(0x1d9) };
    assert_eq!(debug, super::cpu::debug_control(), "DEBUGCTL");
    for msr in [0x174, 0xC000_0083, 0xC000_0102] {
        // SAFETY: SYSENTER_CS, CSTAR and KERNEL_GS_BASE exist on
        // every CPU with long mode.
        assert_eq!(unsafe { rdmsr(msr) }, 0, "MSR {msr:#x}");
    }
    // What can come right after a SYSCALL has a stack of its own: the
    // `ist` byte of each gate.
    let mut idtr = [0u16; 5];
    // SAFETY: SIDT writes 10 bytes.
    unsafe { core::arch::asm!("sidt [{}]", in(reg) &mut idtr, options(nostack)) };
    let base = (1..5).fold(0, |b, i| b | u64::from(idtr[i]) << (16 * (i - 1)));
    for vector in [1, 2, 8, 18] {
        // SAFETY: the kernel's IDT has 256 gates of 16 bytes, which are only
        // read after boot.
        let ist = unsafe { *((base + vector * 16 + 4) as *const u8) };
        assert_eq!(ist, 1, "the stack of vector {vector}");
    }
    // No breakpoint is on: one on a cell's data, hit as it loads SS, would
    // trap at the kernel's first instruction after a `SYSCALL`.
    let dr7: u64;
    // SAFETY: reading DR7 has no side effects.
    unsafe { core::arch::asm!("mov {}, dr7", out(reg) dr7) };
    assert_eq!(dr7 & 0xff, 0, "DR7");
    0
}

/// Runs `check` on every CPU; it returns 0.
fn every_cpu(check: fn(u64) -> u64) {
    assert_eq!(check(0), 0, "CPU 0");
    for cpu in 1..crate::smp::count() {
        crate::smp::post(cpu, check, 0);
        assert_eq!(crate::smp::join(cpu), 0, "CPU {cpu}");
    }
}

/// Spec `isolation`, "No descriptor table in a cell's memory", on every
/// CPU. LDTR reads 0 as a CPU starts too, so its table is asked for.
fn no_cpu_has_a_local_descriptor_table() {
    every_cpu(has_a_local_table);
}

fn pvh_start_info_is_valid() {
    super::boot::assert_boot_info_is_valid();
}

/// A cell reads the CPU's counter directly (`ticks`: `CNTVCT_EL0` and
/// `CNTFRQ_EL0` on AArch64, `rdtsc` on x86_64), without a trap killing it,
/// on whichever CPU it runs (change `add-node-workload`).
fn a_cell_reads_the_counter() {
    crate::tests::run_expected("ticks");
}

/// Across a wait and back to the periodic tick, the local APIC timer is
/// never periodic with a count shorter than the tick's, whatever the wait
/// was (design D1 of `fix-apic-tick-restart`): a periodic timer of one
/// count (16 ns) fired back to back under QEMU's lock and stopped every
/// CPU. The writes are replayed on a model of the timer's mode and count,
/// after each one.
fn the_timer_is_never_periodic_with_a_short_count() {
    use super::irq::{INITIAL_COUNT, LVT_TIMER, PERIODIC, tick_writes, wait_writes};
    const TICK: u32 = 625_000; // 10 ms
    // The periodic tick, as `init` leaves it.
    let (mut periodic, mut count) = (true, TICK);
    for ns in [0, 1, 15, 16, 17, 1_000, 9_999_999, u64::MAX] {
        for (reg, value) in wait_writes(ns).into_iter().chain(tick_writes(TICK)) {
            match reg {
                LVT_TIMER => periodic = value & PERIODIC != 0,
                INITIAL_COUNT => count = value,
                _ => panic!("unexpected register {reg:#x}"),
            }
            assert!(
                !periodic || count == TICK,
                "periodic with {count} counts after a wait of {ns} ns"
            );
        }
        assert!(periodic && count == TICK, "back to the tick after {ns} ns");
    }
}

/// Under the `baseline` CPU profile a cell's `CPUID` answers the host's
/// words with their instruction-set bits masked to x86-64-v2, every other
/// bit as the CPU has it, where the CPU has CPUID faulting; without it
/// (QEMU's emulation) the cell is refused with the reason. Under `host`
/// it reads the CPU (design D3 of `add-cpu-profile`). The test says which
/// case ran.
fn the_baseline_profile_masks_cpuid() {
    use core::arch::x86_64::__cpuid_count;
    use rhizo_cell::cpu::{CANNOT_HIDE, Name, Seen, cpuid};
    use rhizo_hal::Console;
    let leaves = [
        (1, 0, 2),
        (1, 0, 3),
        (7, 0, 1),
        (7, 0, 2),
        (7, 0, 3),
        (7, 1, 0),
    ];
    let ext = [(0x8000_0001, 0, 2), (0x8000_0001, 0, 3)];
    let max = __cpuid_count(0, 0).eax;
    let sub = if max >= 7 { __cpuid_count(7, 0).eax } else { 0 };
    let has_ext = __cpuid_count(0x8000_0000, 0).eax >= 0x8000_0001;
    let line = |seen: Option<rhizo_cell::cpu::Features>| {
        let mut out = alloc::string::String::from("cpuid ");
        for (i, &(leaf, s, reg)) in leaves.iter().chain(&ext).enumerate() {
            let present = match i {
                0 | 1 => true,
                5 => max >= 7 && sub >= 1,
                6 | 7 => has_ext,
                _ => max >= 7,
            };
            let r = __cpuid_count(leaf, s);
            let mut words = [r.eax, r.ebx, r.ecx, r.edx];
            if let Some(seen) = seen {
                words = cpuid(leaf, s, words, seen);
            }
            let w = if present { words[reg] } else { 0 };
            out.push_str(&alloc::format!("{w:x} "));
        }
        out.push('\n');
        out
    };
    let host = crate::tests::cpu_view(Name::Host).expect("the host profile is kept");
    assert_eq!(host, line(None));
    let profile = Seen::resolve(
        Name::Baseline,
        super::user::MACHINE,
        super::user::cpu_features(),
    );
    let note: &[u8] = match crate::tests::cpu_view(Name::Baseline) {
        Ok(seen) => {
            assert!(super::user::can_hide() || profile.features.is_none());
            assert_eq!(seen, line(profile.features));
            b"(CPUID faulting) "
        }
        Err(why) => {
            assert!(!super::user::can_hide() && profile.features.is_some());
            assert_eq!(why, CANNOT_HIDE);
            b"(no CPUID faulting: refused) "
        }
    };
    super::console::BootConsole.write_bytes(note);
}
