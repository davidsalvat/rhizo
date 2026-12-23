//! Measurement only, never merged: what the speculation controls cost.
use super::cpu::{EFER, rdmsr, wrmsr};
use core::arch::{asm, x86_64::{__cpuid, __cpuid_count, _rdtsc}};

/// CPUID words that matter: 7.0 EDX, 7.2 EDX, 8000_0008 EBX, 8000_0021 EAX, capabilities.
pub fn words() -> [u64; 6] {
    let ext = __cpuid(0x8000_0000).eax;
    let l7 = __cpuid_count(7, 0);
    let e = |l: u32| if ext >= l { Some(__cpuid(l)) } else { None };
    let caps = if l7.edx & (1 << 29) != 0 { unsafe { rdmsr(0x10a) } } else { 0 };
    [
        l7.edx as u64,
        if l7.eax >= 2 { __cpuid_count(7, 2).edx as u64 } else { 0 },
        e(0x8000_0008).map_or(0, |l| l.ebx) as u64,
        e(0x8000_0021).map_or(0, |l| l.eax) as u64,
        e(0x8000_0021).map_or(0, |l| l.ecx) as u64,
        caps,
    ]
}
/// SPEC_CTRL | AIBRSE in bit 32, set on this CPU.
pub fn set(v: u64) -> u64 {
    let w = words();
    unsafe {
        if w[0] & (3 << 26) != 0 || w[2] & (1 << 14 | 1 << 15) != 0 {
            wrmsr(0x48, v & 0xffff_ffff);
        }
        if w[3] & (1 << 8) != 0 {
            let e = rdmsr(EFER) & !(1 << 21);
            wrmsr(EFER, e | if v >> 32 & 1 != 0 { 1 << 21 } else { 0 });
        }
    }
    0
}
fn median(mut f: impl FnMut()) -> u64 {
    let mut t = [0u64; 201];
    for s in &mut t {
        unsafe {
            asm!("lfence");
            let a = _rdtsc();
            f();
            asm!("lfence");
            *s = _rdtsc() - a;
        }
    }
    t.sort_unstable();
    t[100]
}
/// A run of `OUTER` nested calls, each with `INNER` pairs of taken branches,
/// that replaces the branch history (5 and 5, or 12 and 7).
#[inline(never)]
fn clear_history<const OUTER: u32, const INNER: u32>() {
    // SAFETY: every call is matched by a return; no red zone on this target.
    unsafe {
        asm!(
            "mov {o:e}, {outer}", "call 20f", "jmp 60f",
            ".p2align 6", "20: call 30f", "ret",
            ".p2align 6", "30: mov {i:e}, {inner}",
            "40: jmp 50f", "nop",
            "50: dec {i:e}", "jnz 40b", "dec {o:e}", "jnz 20b", "ret",
            "60: lfence",
            o = out(reg) _, i = out(reg) _, outer = const OUTER, inner = const INNER,
        );
    }
}
fn verw() {
    let ds: u16;
    // SAFETY: reads a selector and checks it; changes flags alone.
    unsafe {
        asm!("mov {0:x}, ss", out(reg) ds);
        asm!("verw word ptr [{}]", in(reg) &ds);
    }
}
/// What every system call of a cell also does: 0 nothing, 1 the short run,
/// 2 the long run, 3 VERW.
pub static EACH_CALL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[inline(always)]
pub fn each_call() {
    match EACH_CALL.load(core::sync::atomic::Ordering::Relaxed) {
        0 => {}
        1 => clear_history::<5, 5>(),
        2 => clear_history::<12, 7>(),
        _ => verw(),
    }
}
/// TSC ticks of: nothing, the short run, the long run.
pub fn history() -> [u64; 3] {
    [median(|| ()), median(clear_history::<5, 5>), median(clear_history::<12, 7>)]
}
/// TSC ticks of: nothing, IBPB, SPEC_CTRL write, VERW, a CPUID exit.
pub fn raw() -> [u64; 5] {
    let w = words();
    let ibpb = w[0] & (1 << 26) != 0 || w[2] & (1 << 12) != 0;
    let ctrl = w[0] & (3 << 26) != 0 || w[2] & (1 << 14 | 1 << 15) != 0;
    let ds: u16;
    unsafe { asm!("mov {0:x}, ss", out(reg) ds) };
    let now = if ctrl { unsafe { rdmsr(0x48) } } else { 0 };
    [
        median(|| ()),
        if ibpb { median(|| unsafe { wrmsr(0x49, 1) }) } else { 0 },
        if ctrl { median(|| unsafe { wrmsr(0x48, now) }) } else { 0 },
        median(|| unsafe { asm!("verw word ptr [{}]", in(reg) &ds) }),
        median(|| { __cpuid(0); }),
    ]
}
