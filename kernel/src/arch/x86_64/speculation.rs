//! The CPU's own separation of kernel predictions from cells', turned on
//! once per CPU (change `contain-speculation`, design D1).

use super::cpu::{EFER, rdmsr, wrmsr};
use core::arch::asm;
use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::sync::atomic::{AtomicBool, Ordering};
use rhizo_core::speculation::{Missing, Plan, X86};

const IA32_SPEC_CTRL: u32 = 0x48;
/// Writing [`IBPB`] here is the indirect branch predictor barrier.
const IA32_PRED_CMD: u32 = 0x49;
const IBPB: u64 = 1;
const IA32_ARCH_CAPABILITIES: u32 = 0x10a;
/// `EFER.AIBRSE`: automatic IBRS.
const AIBRSE: u64 = 1 << 21;

/// Whether the CPUs have a barrier for their predictors.
static BARRIER: AtomicBool = AtomicBool::new(false);

/// Whether [`barrier`] does anything.
#[inline(always)]
pub fn has_barrier() -> bool {
    BARRIER.load(Ordering::Relaxed)
}

/// Keeps indirect branches and returns from following what ran before, on
/// a CPU that can: IBPB, then 32 harmless entries in the return stack,
/// which not every CPU's IBPB empties.
pub fn barrier() {
    if !has_barrier() {
        return;
    }
    COUNT.fetch_add(1, Ordering::Relaxed);
    let parts = PARTS.load(Ordering::Relaxed);
    if parts & 1 != 0 {
        // SAFETY: as below.
        unsafe { wrmsr(IA32_PRED_CMD, IBPB) };
    }
    if parts & 2 != 0 {
        fill();
    }
}

/// Measurement only: which parts of the barrier run (1 IBPB, 2 the calls),
/// and how many barriers ran.
pub static PARTS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(3);
pub static COUNT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Measurement only: median TSC ticks of the barrier as `PARTS` has it.
pub fn raw() -> u64 {
    let mut t = [0u64; 201];
    for s in &mut t {
        // SAFETY: reading the TSC between two fences.
        unsafe {
            asm!("lfence");
            let a = core::arch::x86_64::_rdtsc();
            barrier();
            asm!("lfence");
            *s = core::arch::x86_64::_rdtsc() - a;
        }
    }
    t.sort_unstable();
    t[100]
}

#[inline(always)]
fn fill() {
    // SAFETY: `BARRIER` is set only where CPUID offers IBPB, which changes
    // predictions alone. Each call goes to the next `3:` and never returns
    // (a guess that it does waits at `4:`); its return address goes on the
    // stack, which `add` gives back: 256 bytes, no red zone on this target.
    unsafe {
        asm!(
            "mov {left:e}, 32",
            "2: call 3f",
            "4: pause",
            "lfence",
            "jmp 4b",
            "3: dec {left:e}",
            "jnz 2b",
            "add rsp, 32 * 8",
            "lfence",
            left = out(reg) _,
        );
    }
}

/// Turns [`barrier`] on, where the CPU has one, or off.
#[cfg(feature = "bench-cell")]
pub fn set_barrier(on: bool) {
    BARRIER.store(on && !plan().missing.barrier, Ordering::Relaxed);
}

/// What this CPU turns on and what it does not show.
fn plan() -> Plan {
    let leaf7 = (__cpuid(0).eax >= 7).then(|| __cpuid_count(7, 0));
    let leaf7_edx = leaf7.map_or(0, |l| l.edx);
    let highest = __cpuid(0x8000_0000).eax;
    let extended = |leaf| (highest >= leaf).then(|| __cpuid(leaf));
    X86 {
        amd: super::user::amd_like(),
        signature: __cpuid(1).eax,
        leaf7_ebx: leaf7.map_or(0, |l| l.ebx),
        leaf7_edx,
        leaf7_2_edx: match leaf7 {
            Some(l) if l.eax >= 2 => __cpuid_count(7, 2).edx,
            _ => 0,
        },
        ext8_ebx: extended(0x8000_0008).map_or(0, |l| l.ebx),
        ext21_eax: extended(0x8000_0021).map_or(0, |l| l.eax),
        ext21_ecx: extended(0x8000_0021).map_or(0, |l| l.ecx),
        capabilities: if leaf7_edx & X86::HAS_CAPABILITIES != 0 {
            // SAFETY: CPUID.7.0:EDX[29] says the MSR exists.
            unsafe { rdmsr(IA32_ARCH_CAPABILITIES) }
        } else {
            0
        },
    }
    .plan()
}

/// Turns on what this CPU offers; returns what it does not show. Once per CPU,
/// before it runs a cell.
pub fn init_cpu() -> Missing {
    let plan = plan();
    BARRIER.store(!plan.missing.barrier, Ordering::Relaxed);
    // SAFETY: CPUID offers each bit set, so its register exists and takes
    // it; they only restrict what the CPU predicts.
    unsafe {
        if plan.spec_ctrl != 0 {
            wrmsr(IA32_SPEC_CTRL, rdmsr(IA32_SPEC_CTRL) | plan.spec_ctrl);
        }
        if plan.auto_ibrs {
            wrmsr(EFER, rdmsr(EFER) | AIBRSE);
        }
    }
    plan.missing
}

/// Whether this CPU has on all that [`init_cpu`] turns on.
#[cfg(feature = "ktest")]
pub fn is_on() -> bool {
    let plan = plan();
    // SAFETY: as in `init_cpu`; EFER always exists. Reads change nothing.
    unsafe {
        (plan.spec_ctrl == 0 || rdmsr(IA32_SPEC_CTRL) & plan.spec_ctrl == plan.spec_ctrl)
            && (!plan.auto_ibrs || rdmsr(EFER) & AIBRSE != 0)
    }
}
