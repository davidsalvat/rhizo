//! Measurement only, never merged.
use super::*;
use crate::arch::probe;

fn all(v: u64) {
    for cpu in 1..crate::smp::count() {
        crate::smp::post(cpu, probe::set, v);
        crate::smp::join(cpu);
    }
    probe::set(v);
}

/// 8 cells per CPU of `wasm` (an interpreter: indirect branches) and `piper`.
fn batch(argv: &[&[u8]], n: usize) -> u64 {
    let image = test_image(core::str::from_utf8(argv[0]).unwrap_or(""));
    let mut t: Vec<u64> = (0..5)
        .map(|_| {
            let mut host = Host::new();
            for _ in 0..n * crate::smp::count() {
                host.spawn(image, argv, false, false).expect("spawn");
            }
            let t0 = bench_clock();
            host.run(|_| false);
            bench_ns(bench_clock() - t0).unwrap_or(0)
        })
        .collect();
    t.sort_unstable();
    t[2]
}

pub fn run(console: &mut impl Console) {
    use core::fmt::Write;
    let w = probe::words();
    let mut c = rhizo_hal::ConsoleWriter(console);
    let _ = writeln!(c, "PROBE cpus={} words={w:x?}", crate::smp::count());
    let _ = writeln!(c, "PROBE raw none,ibpb,spec_ctrl,verw,cpuid ticks={:?} tsc_per_us={}", probe::raw(), {
        let t = 1_000_000u64;
        t * 1000 / bench_ns(t).unwrap_or(1).max(1)
    });
    let amd = crate::arch::user::amd_like();
    let mut settings: Vec<(&str, u64)> = alloc::vec![("off", 0)];
    let stibp = if amd { w[2] & (1 << 15) != 0 } else { w[0] & (1 << 27) != 0 };
    if stibp {
        settings.push(("stibp", 2));
    }
    if !amd && w[5] & 2 != 0 {
        settings.push(("ibrs", 1));
        if w[1] & 16 != 0 {
            settings.push(("ibrs+bhi", 1 | 1 << 10));
        }
    }
    if amd && w[3] & (1 << 8) != 0 {
        settings.push(("auto", 1 << 32));
        settings.push(("auto+stibp", 1 << 32 | 2));
    }
    for round in 0..4 {
        for &(name, v) in &settings {
            all(v);
            let syscall = bench_ns(syscall_ticks() * 100).unwrap_or(0);
            let (switch, wasm, warm) = (switch_ns(Host::new()), batch(&[b"wasm"], 4), batch(&[b"libc_warm"], 4));
            let piper = batch(&[b"piper", b"20000"], 4);
            let _ = writeln!(
                c,
                "PROBE round={round} set={name} syscall_x100={syscall} switch={switch} wasm={wasm} libc={warm} piper={piper}"
            );
        }
    }
}
