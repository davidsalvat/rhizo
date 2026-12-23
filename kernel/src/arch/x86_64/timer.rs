//! Cycle counter: the Time Stamp Counter, and its conversion to time.
//!
//! The TSC frequency is found lazily, the first time a conversion is needed
//! (never on the boot path): from KVM's paravirtual clock when running on
//! KVM (QEMU with KVM, Firecracker, Cloud Hypervisor), else from CPUID leaves
//! 0x15/0x16, else by timing the legacy PIT for 10 ms, else (in builds that
//! run cells) against the local APIC timer.

use super::boot::layout;
use super::port::{inb, outb};
use crate::sync::Global;
use core::arch::x86_64::__cpuid;
use core::sync::atomic::{AtomicU64, Ordering};
use rhizo_hal::CycleCounter;

/// The CPU's time stamp counter.
#[derive(Debug, Clone, Copy)]
pub struct Counter;

impl CycleCounter for Counter {
    fn cycles(&self) -> u64 {
        // SAFETY: `rdtsc` is available on every x86_64 CPU and only reads.
        unsafe { core::arch::x86_64::_rdtsc() }
    }
}

/// Conversion `ns = (cycles << shift) * mul >> 32` (`shift` may be negative),
/// packed as `mul << 8 | (shift as u8)`; 0 = not found yet, 1 = unknown.
static CONVERSION: AtomicU64 = AtomicU64::new(0);

/// Converts TSC cycles to nanoseconds, or `None` if the frequency is unknown.
pub fn cycles_to_ns(cycles: u64) -> Option<u64> {
    let mut packed = CONVERSION.load(Ordering::Relaxed);
    if packed == 0 {
        packed = calibrate().map_or(1, |(mul, shift)| ((mul as u64) << 8) | shift as u8 as u64);
        CONVERSION.store(packed, Ordering::Relaxed);
    }
    if packed == 1 {
        return None;
    }
    // `(cycles << shift) * mul` is `cycles * (mul << shift)`, which fits in
    // 64 bits (`mul` in 32, `shift` at most 31): one 64-by-64
    // multiplication on every clock read.
    let (mul, shift) = (packed >> 8, packed as u8 as i8);
    let (cycles, mul) = if shift >= 0 {
        (cycles, mul << shift)
    } else {
        (cycles >> -shift, mul)
    };
    Some(((u128::from(cycles) * u128::from(mul)) >> 32) as u64)
}

/// Out of line: inlined, every clock read saved the registers only this uses.
#[cold]
#[inline(never)]
fn calibrate() -> Option<(u32, i8)> {
    kvm_clock().or_else(|| {
        cpuid_frequency()
            .or_else(pit_frequency)
            .or_else(apic_frequency)
            .map(from_hz)
    })
}

/// In builds that run cells, the local APIC timer is set up and can serve as
/// a reference.
fn apic_frequency() -> Option<u64> {
    #[cfg(feature = "cells")]
    return super::irq::tsc_hz();
    #[cfg(not(feature = "cells"))]
    None
}

/// `(mul, shift)` for a frequency in Hz: the smallest shift that makes
/// `mul = 10^9 * 2^32 / (hz << shift)` fit in 32 bits.
fn from_hz(hz: u64) -> (u32, i8) {
    let mut shift = 0;
    loop {
        let mul = (1_000_000_000u128 << 32) / ((hz as u128) << shift);
        if mul <= u32::MAX as u128 || shift == 31 {
            return (mul.min(u32::MAX as u128) as u32, shift);
        }
        shift += 1;
    }
}

/// `pvclock_vcpu_time_info`, written by KVM.
#[repr(C, align(32))]
struct PvClock {
    version: u32,
    pad0: u32,
    tsc_timestamp: u64,
    system_time: u64,
    tsc_to_system_mul: u32,
    tsc_shift: i8,
    flags: u8,
    pad: [u8; 2],
}

static PV_CLOCK: Global<PvClock> = Global::new(PvClock {
    version: 0,
    pad0: 0,
    tsc_timestamp: 0,
    system_time: 0,
    tsc_to_system_mul: 0,
    tsc_shift: 0,
    flags: 0,
    pad: [0; 2],
});

/// KVM's own TSC-to-nanoseconds factors (`MSR_KVM_SYSTEM_TIME_NEW`).
fn kvm_clock() -> Option<(u32, i8)> {
    const MSR_KVM_SYSTEM_TIME_NEW: u32 = 0x4b56_4d01;
    let sig = __cpuid(0x4000_0000);
    let kvm = [sig.ebx, sig.ecx, sig.edx] == [0x4b4d_564b, 0x564b_4d56, 0x4d];
    if !kvm || __cpuid(0x4000_0001).eax & (1 << 3) == 0 {
        return None; // not KVM, or no KVM_FEATURE_CLOCKSOURCE2
    }
    PV_CLOCK.with(|clock| {
        let phys = layout::virt_to_phys(clock as *mut PvClock as u64);
        // SAFETY: the MSR exists (feature bit above); KVM writes the 32-byte
        // structure at `phys`, a static the kernel owns, and stops when the
        // MSR is cleared again below.
        unsafe { super::cpu::wrmsr(MSR_KVM_SYSTEM_TIME_NEW, phys | 1) };
        // SAFETY: KVM filled the structure during the WRMSR exit; volatile
        // because the hypervisor, not this code, wrote it.
        let (mul, shift) = unsafe {
            (
                core::ptr::addr_of!(clock.tsc_to_system_mul).read_volatile(),
                core::ptr::addr_of!(clock.tsc_shift).read_volatile(),
            )
        };
        // SAFETY: disables the updates enabled above.
        unsafe { super::cpu::wrmsr(MSR_KVM_SYSTEM_TIME_NEW, 0) };
        (mul != 0).then_some((mul, shift))
    })
}

/// TSC frequency from CPUID leaf 0x15 (crystal ratio) or 0x16 (base MHz).
fn cpuid_frequency() -> Option<u64> {
    let max = __cpuid(0).eax;
    if max >= 0x15 {
        let l = __cpuid(0x15);
        if l.eax != 0 && l.ebx != 0 && l.ecx != 0 {
            return Some(l.ecx as u64 * l.ebx as u64 / l.eax as u64);
        }
    }
    if max >= 0x16 {
        let mhz = __cpuid(0x16).eax & 0xffff;
        if mhz != 0 {
            return Some(mhz as u64 * 1_000_000);
        }
    }
    None
}

/// Times about 10 ms of the PIT (channel 2, gated through port 0x61): the
/// TSC between two readings of its count, each the tightest of several
/// bracketed by TSC reads (`rhizo_core::clock`, design D1 of
/// `fix-pit-calibration`). Polling for the end of the count instead added
/// any delay in noticing it to the window: under emulation on a busy host
/// the VMM's thread was descheduled there, the frequency came out up to
/// 80% too high, and every wait and clock that much short.
fn pit_frequency() -> Option<u64> {
    const PIT_HZ: u64 = 1_193_182;
    const TICKS: u64 = 11_932; // ~10 ms
    // SAFETY: ports 0x42, 0x43 and 0x61 belong to the legacy PIT and speaker
    // gate; nothing else in the kernel uses them.
    let gate = unsafe { inb(0x61) };
    if gate == 0xff {
        return None; // no PIT
    }
    // A window the count ran out in (it wraps, past 55 ms of delays) is
    // measured again.
    let window = (0..3).find_map(|_| pit_window(gate, TICKS));
    // SAFETY: as above.
    unsafe { outb(0x61, gate) };
    let (cycles, ticks) = window?;
    let hz = rhizo_core::clock::frequency(cycles, ticks, PIT_HZ)?;
    (hz > 250_000_000).then_some(hz)
}

/// TSC cycles and PIT ticks between two readings at least `ticks` apart,
/// the count started afresh; `None` if it ran out in between, or never
/// moved.
fn pit_window(gate: u8, ticks: u64) -> Option<(u64, u64)> {
    // SAFETY: as in `pit_frequency`. Gate on, speaker off; channel 2, low
    // then high byte, mode 0, counting down from 0xffff (55 ms).
    unsafe {
        outb(0x61, (gate & !0x02) | 0x01);
        outb(0x43, 0xb0);
        outb(0x42, 0xff);
        outb(0x42, 0xff);
    }
    pit_reading(); // warm-up: loads the count, translates the code under emulation
    let (t0, c0) = pit_reading();
    let mut spins = 0u64;
    while c0.saturating_sub(pit_count()) < ticks {
        spins += 1;
        if spins > 100_000_000 {
            return None;
        }
    }
    let (t1, c1) = pit_reading();
    // SAFETY: as in `pit_frequency`: bit 5 is channel 2's output, high
    // once the count ran out.
    let ran_out = unsafe { inb(0x61) } & 0x20 != 0;
    (!ran_out && c1 < c0).then(|| (t1 - t0, c0 - c1))
}

/// The PIT channel 2's count and the TSC at that moment (see
/// [`rhizo_core::clock::tightest`]). Never inlined: both ends of the window
/// run the same code.
#[inline(never)]
fn pit_reading() -> (u64, u64) {
    // Eight readings, a count the optimizer cannot see: unrolled, they took
    // 386 more bytes and `.text` to a seventh page, for a path that runs
    // once (issue #215).
    let readings = (0..core::hint::black_box(8)).map(|_| {
        let before = Counter.cycles();
        let count = pit_count();
        rhizo_core::clock::Reading {
            before,
            count,
            after: Counter.cycles(),
        }
    });
    rhizo_core::clock::tightest(readings).unwrap_or((Counter.cycles(), 0))
}

/// The PIT channel 2's current count, latched.
fn pit_count() -> u64 {
    // SAFETY: as in `pit_frequency`: the latch command for channel 2, then
    // its count, low byte first.
    unsafe {
        outb(0x43, 0x80);
        let low = inb(0x42) as u64;
        let high = inb(0x42) as u64;
        high << 8 | low
    }
}
