//! Exception vectors, translation-table activation and TLB maintenance.

use super::console::BootConsole;
use super::power::Machine;
use crate::memory::DirectMap;
use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};
use rhizo_core::exception::{self, Aarch64Exception};
use rhizo_core::smp::MAX_CPUS;
#[cfg(feature = "cells")]
use rhizo_core::speculation::History;
use rhizo_hal::{ExitStatus, PhysicalMemory, Power, Tlb};

// Sixteen vectors of 0x80 bytes in a 2 KiB-aligned table. Exceptions taken
// to EL1 run on SP_EL1.
//
// - From the kernel (vectors 0-7, and 12-15 which never happen because cells
//   cannot run AArch32): record the index in x3 and report the exception.
// - From a cell (vectors 8-11): SP_EL1 points at the cell's `Registers`
//   (`enter_user` put it there), so the vector saves the user state in place,
//   restores the kernel stacks and returns from `rhizo_enter_cell` with the
//   vector index (design decision D3, option B). The kernel stacks are
//   this CPU's: `TPIDR_EL1` points at its `PerCpu`.
//
// Three more tables, for CPUs a cell's branch history follows into the kernel,
// clear it before anything else (design D6 of `contain-speculation`; both
// sequences are those of Arm's Spectre-BHB white paper): with `CLRBHB`
// (`hint #22`), or with a loop of as many taken branches as the core
// remembers, which ends in `SB` (`.inst`: the target has no FEAT_SB) where
// the CPU has it: `DSB` waits for every store the cell left pending too.
// `clear_history` picks each CPU's.
//
// `Registers` layout: pc 0, sp 8, x0-x30 at 16 + 8n, tls 264, flags 272.
// `PerCpu` layout: index 0, kernel sp 8, exception stack top 16, history
// loop 24.
core::arch::global_asm!(
    r#"
    .macro RHIZO_VECTOR n
    .balign 0x80
    mov     x3, #\n
    b       rhizo_vector_common
    .endm

    .macro RHIZO_EL0_VECTOR n
    .balign 0x80
    stp     x0, x1, [sp, #16]
    mov     x0, #\n
    b       rhizo_el0_trap
    .endm

    .macro RHIZO_EL0_VECTOR_CLRBHB n
    .balign 0x80
    stp     x0, x1, [sp, #16]
    hint    #22
    isb
    mov     x0, #\n
    b       rhizo_el0_trap
    .endm

    .macro RHIZO_HISTORY_LOOP
    .balign 0x80
    stp     x0, x1, [sp, #16]
    mrs     x0, tpidr_el1
    ldr     x0, [x0, #24]
1:  b       2f
2:  subs    x0, x0, #1
    b.ne    1b
    .endm

    .macro RHIZO_EL0_VECTOR_LOOP_SB n
    RHIZO_HISTORY_LOOP
    .inst   0xd50330ff
    mov     x0, #\n
    b       rhizo_el0_trap
    .endm

    .macro RHIZO_EL0_VECTOR_LOOP n
    RHIZO_HISTORY_LOOP
    dsb     sy
    isb
    mov     x0, #\n
    b       rhizo_el0_trap
    .endm

    .macro RHIZO_VECTORS name, el0
    .balign 2048
    .global \name
\name:
    .irp n, 0,1,2,3,4,5,6,7
    RHIZO_VECTOR \n
    .endr
    .irp n, 8,9,10,11
    \el0 \n
    .endr
    .irp n, 12,13,14,15
    RHIZO_VECTOR \n
    .endr
    .endm

    .text
    RHIZO_VECTORS rhizo_vectors, RHIZO_EL0_VECTOR
    RHIZO_VECTORS rhizo_vectors_clrbhb, RHIZO_EL0_VECTOR_CLRBHB
    RHIZO_VECTORS rhizo_vectors_loop, RHIZO_EL0_VECTOR_LOOP
    RHIZO_VECTORS rhizo_vectors_loop_sb, RHIZO_EL0_VECTOR_LOOP_SB

rhizo_vector_common:
    mrs     x0, esr_el1
    mrs     x1, far_el1
    mrs     x2, elr_el1
    bl      rhizo_exception_handler
1:  wfe
    b       1b

rhizo_el0_trap:
    stp     x2, x3, [sp, #32]
    stp     x4, x5, [sp, #48]
    stp     x6, x7, [sp, #64]
    stp     x8, x9, [sp, #80]
    stp     x10, x11, [sp, #96]
    stp     x12, x13, [sp, #112]
    stp     x14, x15, [sp, #128]
    stp     x16, x17, [sp, #144]
    stp     x18, x19, [sp, #160]
    stp     x20, x21, [sp, #176]
    stp     x22, x23, [sp, #192]
    stp     x24, x25, [sp, #208]
    stp     x26, x27, [sp, #224]
    stp     x28, x29, [sp, #240]
    str     x30, [sp, #256]
    mrs     x1, elr_el1
    mrs     x2, sp_el0
    stp     x1, x2, [sp, #0]
    mrs     x1, tpidr_el0
    mrs     x2, spsr_el1
    stp     x1, x2, [sp, #264]
    mrs     x1, tpidr_el1
    ldr     x2, [x1, #16]
    mov     sp, x2
    msr     spsel, #0
    ldr     x2, [x1, #8]
    mov     sp, x2
    ldp     x19, x20, [sp, #16]
    ldp     x21, x22, [sp, #32]
    ldp     x23, x24, [sp, #48]
    ldp     x25, x26, [sp, #64]
    ldp     x27, x28, [sp, #80]
    ldp     x29, x30, [sp], #96
    ret

    // u64 rhizo_enter_cell(Registers *regs): runs the cell until it traps.
    .global rhizo_enter_cell
rhizo_enter_cell:
    stp     x29, x30, [sp, #-96]!
    stp     x19, x20, [sp, #16]
    stp     x21, x22, [sp, #32]
    stp     x23, x24, [sp, #48]
    stp     x25, x26, [sp, #64]
    stp     x27, x28, [sp, #80]
    mrs     x1, tpidr_el1
    mov     x2, sp
    str     x2, [x1, #8]
    msr     spsel, #1
    mov     sp, x0
    ldp     x1, x2, [sp, #0]
    msr     elr_el1, x1
    msr     sp_el0, x2
    ldp     x1, x2, [sp, #264]
    msr     tpidr_el0, x1
    and     x2, x2, #0xf0000000     // only NZCV: EL0t, AArch64, unmasked
    msr     spsr_el1, x2
    ldp     x0, x1, [sp, #16]
    ldp     x2, x3, [sp, #32]
    ldp     x4, x5, [sp, #48]
    ldp     x6, x7, [sp, #64]
    ldp     x8, x9, [sp, #80]
    ldp     x10, x11, [sp, #96]
    ldp     x12, x13, [sp, #112]
    ldp     x14, x15, [sp, #128]
    ldp     x16, x17, [sp, #144]
    ldp     x18, x19, [sp, #160]
    ldp     x20, x21, [sp, #176]
    ldp     x22, x23, [sp, #192]
    ldp     x24, x25, [sp, #208]
    ldp     x26, x27, [sp, #224]
    ldp     x28, x29, [sp, #240]
    ldr     x30, [sp, #256]
    eret

    .ltorg
    "#
);

/// What each CPU keeps for itself, found through `TPIDR_EL1` (set by the
/// entry code before any Rust code runs on the CPU).
#[repr(C)]
#[derive(Debug)]
pub struct PerCpu {
    /// The CPU's number: 0 for the boot CPU (spec `multi-core`).
    index: AtomicU64,
    /// Kernel stack pointer saved while a cell runs on this CPU.
    kernel_sp: AtomicU64,
    /// Top of this CPU's exception stack (`SP_EL1` when no cell runs).
    exception_stack: AtomicU64,
    /// Turns of the loop in `rhizo_vectors_loop` and `_loop_sb`.
    history_loop: AtomicU64,
}

/// Per-CPU data of every CPU, by number.
#[unsafe(export_name = "rhizo_percpu")]
static PERCPU: [PerCpu; MAX_CPUS] = [const {
    PerCpu {
        index: AtomicU64::new(0),
        kernel_sp: AtomicU64::new(0),
        exception_stack: AtomicU64::new(0),
        history_loop: AtomicU64::new(1),
    }
}; MAX_CPUS];

/// Makes this CPU's entries from cells clear the branch history as
/// `history` says. The next entry does.
#[cfg(feature = "cells")]
pub(super) fn clear_history(history: History) {
    unsafe extern "C" {
        static rhizo_vectors: u8;
        static rhizo_vectors_clrbhb: u8;
        static rhizo_vectors_loop: u8;
        static rhizo_vectors_loop_sb: u8;
    }
    let table = match history {
        History::Apart | History::Firmware => &raw const rhizo_vectors,
        History::Instruction => &raw const rhizo_vectors_clrbhb,
        History::Loop { turns, sb } => {
            PERCPU[index()].history_loop.store(turns, Ordering::Relaxed);
            if sb {
                &raw const rhizo_vectors_loop_sb
            } else {
                &raw const rhizo_vectors_loop
            }
        }
    };
    // SAFETY: each is a whole vector table, aligned to 2 KiB, that does the
    // same but for the clearing; the loop's count, which the CPU itself
    // reads, is stored above and is at least 1.
    unsafe { asm!("msr vbar_el1, {}", "isb", in(reg) table, options(nostack)) };
}

/// The number of the CPU running this code.
pub fn index() -> usize {
    let percpu: *const PerCpu;
    // SAFETY: reading TPIDR_EL1 has no side effects.
    unsafe { asm!("mrs {}, tpidr_el1", out(reg) percpu, options(nomem, nostack, preserves_flags)) };
    // SAFETY: the entry code points TPIDR_EL1 at this CPU's entry of
    // `PERCPU` before any Rust code runs, and never changes it.
    unsafe { (*percpu).index.load(Ordering::Relaxed) as usize }
}

/// Prepares the per-CPU data of secondary CPU `cpu`, whose exception stack
/// tops at `exception_stack`; returns its address (for `TPIDR_EL1`).
#[cfg(feature = "cells")]
pub(super) fn percpu(cpu: usize, exception_stack: u64) -> u64 {
    let p = &PERCPU[cpu];
    p.index.store(cpu as u64, Ordering::Relaxed);
    p.exception_stack.store(exception_stack, Ordering::Relaxed);
    p as *const PerCpu as u64
}

/// Lower-half table loaded in each CPU's `TTBR0_EL1`, by CPU number: the
/// empty one, or a cell's (managed by [`super::user`]).
pub(super) static USER_ROOT: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
pub(super) static EMPTY_ROOT: AtomicU64 = AtomicU64::new(0);

#[unsafe(no_mangle)]
extern "C" fn rhizo_exception_handler(esr: u64, far: u64, elr: u64, _vector: u64) -> ! {
    #[cfg(feature = "cells")]
    let guard = crate::smp::stack_guard(index());
    #[cfg(not(feature = "cells"))]
    let guard = super::boot::layout::stack_guard();
    exception::report_aarch64(
        &mut BootConsole,
        &Aarch64Exception {
            esr,
            far,
            elr,
            stack_guard: (guard, guard + rhizo_mm::FRAME_SIZE),
        },
    );
    Machine.exit(ExitStatus::Failure)
}

/// Nothing to do: the entry code installs `VBAR_EL1` and both stacks.
pub fn init() {}

/// AArch64 with a 4 KiB granule always has 1 GiB blocks at level 1.
pub fn supports_1gib_pages() -> bool {
    true
}

/// Switches to the kernel tables rooted at `root` (`TTBR1_EL1`) and an empty
/// lower half (`TTBR0_EL1`, a fresh zeroed table from `alloc`).
///
/// # Safety
/// The new tables must map the currently executing code, the stack and all
/// kernel data at the same virtual addresses.
pub unsafe fn activate(root: u64, alloc: &mut impl FnMut() -> Option<u64>) {
    let empty = alloc().expect("a frame for the empty lower-half table");
    DirectMap.zero_frame(empty);
    EMPTY_ROOT.store(empty, Ordering::Relaxed);
    USER_ROOT[index()].store(empty, Ordering::Relaxed);
    // SAFETY: guaranteed by the caller; the barriers make the table writes
    // visible to the walker before the switch and drop stale translations.
    unsafe {
        asm!(
            "dsb ishst",
            "msr ttbr0_el1, {low}",
            "msr ttbr1_el1, {high}",
            "isb",
            "tlbi vmalle1is",
            "dsb ish",
            "isb",
            low = in(reg) empty,
            high = in(reg) root,
            options(nostack)
        );
    }
}

/// TLB maintenance broadcast to every core (inner shareable).
#[derive(Debug)]
pub struct CpuTlb;

impl Tlb for CpuTlb {
    fn flush_page(&mut self, virt: u64) {
        // SAFETY: invalidating a translation (all ASIDs) only drops cached
        // entries; the barriers order it with the preceding table write.
        unsafe {
            asm!(
                "dsb ishst",
                "tlbi vaae1is, {page}",
                "dsb ish",
                "isb",
                page = in(reg) (virt >> 12) & 0xfff_ffff_ffff,
                options(nostack)
            );
        }
    }

    /// The parts of a group (design D6 of `cow-groups`): one barrier
    /// before and one after all their invalidations.
    fn flush_some(&mut self, virt: u64, parts: u8) {
        // SAFETY: as in `flush_page`: invalidations only drop cached
        // entries, ordered after the table writes before them.
        unsafe { asm!("dsb ishst", options(nostack)) };
        for i in (0..8).filter(|i| parts & (1 << i) != 0) {
            let page = ((virt + i * 4096) >> 12) & 0xfff_ffff_ffff;
            // SAFETY: as above.
            unsafe { asm!("tlbi vaae1is, {page}", page = in(reg) page, options(nostack)) };
        }
        // SAFETY: as above; completes them on every core.
        unsafe { asm!("dsb ish", "isb", options(nostack)) };
    }
}

/// Drops every EL1 translation and walk-cache entry on every core (inner
/// shareable).
#[cfg(feature = "cells")]
pub fn flush_all() {
    // SAFETY: invalidating translations only drops cached entries; the
    // barriers order it with the preceding table writes.
    unsafe {
        asm!(
            "dsb ishst",
            "tlbi vmalle1is",
            "dsb ish",
            "isb",
            options(nostack)
        );
    }
}

/// Executes an undefined instruction (self-check `ktest-invalid-opcode`).
#[cfg(feature = "ktest")]
pub fn execute_invalid_instruction() {
    // SAFETY: deliberately undefined; the exception ends the run.
    unsafe { asm!("udf #0") };
}
