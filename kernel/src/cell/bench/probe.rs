//! Measurement only, never merged.
use super::*;
use crate::arch::probe;

pub fn run(console: &mut impl Console) {
    use core::fmt::Write;
    let w = probe::words();
    let mut c = rhizo_hal::ConsoleWriter(console);
    let _ = writeln!(c, "PROBE cpus={} words={w:x?}", crate::smp::count());
    let _ = writeln!(c, "PROBE raw none,ibpb,spec_ctrl,verw,cpuid ticks={:?} tsc_per_us={}", probe::raw(), {
        let t = 1_000_000u64;
        t * 1000 / bench_ns(t).unwrap_or(1).max(1)
    });
    let _ = writeln!(c, "PROBE history none,short,long ticks={:?}", probe::history());
    let l = core::arch::x86_64::__cpuid(1).eax;
    let _ = writeln!(c, "PROBE signature={l:#x}");
    for round in 0..5 {
        for (mode, name) in ["none", "short", "long", "verw"].into_iter().enumerate() {
            probe::EACH_CALL.store(mode as u64, core::sync::atomic::Ordering::Relaxed);
            let syscall = bench_ns(syscall_ticks() * 100).unwrap_or(0);
            let _ = writeln!(c, "PROBE round={round} each_call={name} syscall_x100={syscall}");
        }
    }
    probe::EACH_CALL.store(0, core::sync::atomic::Ordering::Relaxed);
}
