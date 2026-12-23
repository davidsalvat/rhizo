//! Running cell code at EL0: entry, return on `SVC` or an exception, and
//! the lower-half table switch (design decision D3). The vectors and the
//! entry code are in `cpu.rs`.

use super::cpu::{EMPTY_ROOT, USER_ROOT, index};
use core::arch::asm;
use core::sync::atomic::{AtomicBool, Ordering};
use rhizo_cell::cpu::{Features, Seen};
use rhizo_cell::{FpState, Registers};
use rhizo_core::exception::{self, Aarch64Exception};
use rhizo_core::smp::MAX_CPUS;
use rhizo_hal::Console;

/// ELF machine of cell executables.
pub const MACHINE: rhizo_cell::elf::Machine = rhizo_cell::elf::Machine::Aarch64;
/// System-call convention of cells.
pub const ABI: rhizo_abi::Arch = rhizo_abi::Arch::Aarch64;
/// Whether a cell's root table must carry the kernel half: no, the kernel
/// lives in `TTBR1_EL1` and the cell's table goes in `TTBR0_EL1`.
pub const CELL_ROOT_HAS_KERNEL_HALF: bool = false;
/// Whether a TLB flush reaches every CPU: yes, the kernel only uses the
/// inner-shareable (broadcast) `TLBI` forms for cell translations.
pub const TLB_FLUSH_IS_BROADCAST: bool = true;

unsafe extern "C" {
    fn rhizo_enter_cell(regs: *mut Registers) -> u64;
}

/// Why a cell stopped running.
#[derive(Debug, Clone, Copy)]
pub enum Trap {
    /// `SVC #0`: the system call is in the saved registers.
    Syscall,
    /// An interrupt (the end of its time slice): the cell can be resumed.
    Interrupt,
    /// The sampling interrupt of the performance counters (spec
    /// `profiling`): `pc` of the saved registers is the sample; resume.
    Sample,
    /// The first FP/SIMD instruction of a thread that had not used them
    /// (see [`fp_trap`]): load its state and resume.
    FpUnavailable,
    /// Any other exception: the cell cannot continue.
    Fault(UserFault),
}

/// An exception raised by cell code.
#[derive(Debug, Clone, Copy)]
pub struct UserFault(Aarch64Exception);

impl UserFault {
    /// The address of an access to a page that is not mapped (translation
    /// fault, data or instruction abort from EL0), if that is what it was.
    pub fn missing_page(&self) -> Option<u64> {
        let ec = (self.0.esr >> 26) & 0x3f;
        let translation = (self.0.esr & 0x3f) >> 2 == 0b0001;
        (matches!(ec, 0x20 | 0x24) && translation).then_some(self.0.far)
    }

    /// The address of a write refused by permissions (a data abort from EL0
    /// with a permission fault on a write), if that is what it was: possibly
    /// a copy-on-write page.
    pub fn write_denied(&self) -> Option<u64> {
        let esr = self.0.esr;
        let permission = (esr & 0x3f) >> 2 == 0b0011;
        let write = esr & (1 << 6) != 0;
        ((esr >> 26) & 0x3f == 0x24 && permission && write).then_some(self.0.far)
    }

    /// The address of an instruction fetch refused by permissions (an
    /// instruction abort from EL0 with a permission fault), if that is what
    /// it was: possibly a write-or-execute page that is writing (change
    /// `node-jit`).
    pub fn exec_denied(&self) -> Option<u64> {
        let esr = self.0.esr;
        let permission = (esr & 0x3f) >> 2 == 0b0011;
        ((esr >> 26) & 0x3f == 0x20 && permission).then_some(self.0.far)
    }

    /// Answers the cell's read of an ID register (`MRS Xt, MIDR_EL1`...,
    /// which EL0 cannot do; `HWCAP_CPUID` tells programs they may, as on
    /// Linux): the value goes to `regs`, which then resume after the
    /// instruction. `insn` reads the instruction at an address of the cell.
    /// Under a profile that hides the CPU's identity (`seen`, asked only
    /// for such a read), `MIDR_EL1` and `REVIDR_EL1` read as zero (design
    /// D3 of `add-cpu-profile`). Returns whether the fault was such a read.
    pub fn emulate(
        &self,
        regs: &mut Registers,
        seen: impl FnOnce() -> Seen,
        insn: impl FnOnce(u64) -> Option<u32>,
    ) -> bool {
        let Some(read) = exception::IdRegisterRead::decode(self.0.esr, || insn(self.0.elr)) else {
            return false;
        };
        let (mut midr, mut revidr): (u64, u64);
        // SAFETY: reading two ID registers at EL1 has no side effect.
        unsafe {
            asm!("mrs {}, midr_el1", "mrs {}, revidr_el1", out(reg) midr, out(reg) revidr, options(nomem, nostack));
        }
        if seen().hides_identity() {
            (midr, revidr) = (0, 0);
        }
        if let Some(rt) = regs.gpr.get_mut(read.rt) {
            *rt = read.value(midr, revidr);
        }
        regs.pc += 4;
        true
    }

    /// The signal this fault raises, with its syndrome for the signal
    /// frame (change `add-signals`, design D7); `None` if it raises none.
    pub fn signal(&self) -> Option<(exception::FaultSignal, Option<u64>)> {
        self.0.signal().map(|s| (s, Some(self.0.esr)))
    }

    /// Prints `cell N killed: <report>`.
    pub fn report(&self, console: &mut impl Console, cell: u32) {
        exception::report_cell_aarch64(console, cell, &self.0);
    }
}

// FP/SIMD state of a cell: q0-q31 at 0-511, FPCR at 512, FPSR at 520.
core::arch::global_asm!(
    r#"
    .arch_extension fp
    .arch_extension simd
    .text
    .global rhizo_fp_save
rhizo_fp_save:
    stp q0, q1, [x0, #0]
    stp q2, q3, [x0, #32]
    stp q4, q5, [x0, #64]
    stp q6, q7, [x0, #96]
    stp q8, q9, [x0, #128]
    stp q10, q11, [x0, #160]
    stp q12, q13, [x0, #192]
    stp q14, q15, [x0, #224]
    stp q16, q17, [x0, #256]
    stp q18, q19, [x0, #288]
    stp q20, q21, [x0, #320]
    stp q22, q23, [x0, #352]
    stp q24, q25, [x0, #384]
    stp q26, q27, [x0, #416]
    stp q28, q29, [x0, #448]
    stp q30, q31, [x0, #480]
    mrs x1, fpcr
    mrs x2, fpsr
    str x1, [x0, #512]
    str x2, [x0, #520]
    ret

    .global rhizo_fp_load
rhizo_fp_load:
    ldp q0, q1, [x0, #0]
    ldp q2, q3, [x0, #32]
    ldp q4, q5, [x0, #64]
    ldp q6, q7, [x0, #96]
    ldp q8, q9, [x0, #128]
    ldp q10, q11, [x0, #160]
    ldp q12, q13, [x0, #192]
    ldp q14, q15, [x0, #224]
    ldp q16, q17, [x0, #256]
    ldp q18, q19, [x0, #288]
    ldp q20, q21, [x0, #320]
    ldp q22, q23, [x0, #352]
    ldp q24, q25, [x0, #384]
    ldp q26, q27, [x0, #416]
    ldp q28, q29, [x0, #448]
    ldp q30, q31, [x0, #480]
    ldr x1, [x0, #512]
    ldr x2, [x0, #520]
    msr fpcr, x1
    msr fpsr, x2
    ret
    "#
);

unsafe extern "C" {
    fn rhizo_fp_save(state: *mut FpState);
    fn rhizo_fp_load(state: *const FpState);
}

/// Whether FP/SIMD use by cell code traps on each CPU (`CPACR_EL1.FPEN` =
/// 0b01: EL0 traps, EL1 does not, so the kernel can still save and load).
static FP_TRAPS: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];

/// Makes FP/SIMD use by cell code trap (`true`) or not on this CPU, writing
/// `CPACR_EL1` only when that changes.
pub fn fp_trap(enable: bool) {
    if FP_TRAPS[index()].swap(enable, Ordering::Relaxed) == enable {
        return;
    }
    let fpen: u64 = if enable { 0b01 } else { 0b11 };
    // SAFETY: CPACR_EL1.FPEN only decides whether FP/SIMD traps; EL1 access
    // stays enabled either way.
    unsafe {
        asm!(
            "mrs {t}, cpacr_el1",
            "bic {t}, {t}, #(3 << 20)",
            "orr {t}, {t}, {f}",
            "msr cpacr_el1, {t}",
            "isb",
            t = out(reg) _,
            f = in(reg) fpen << 20,
            options(nostack)
        );
    }
}

/// Saves the FP/SIMD registers (the kernel never uses them, so they hold the
/// state of the cell that last ran).
pub fn fp_save(state: &mut FpState) {
    // SAFETY: `state` is 528 writable bytes; FP access is enabled at EL1.
    unsafe { rhizo_fp_save(state) }
}

/// Loads the FP/SIMD registers for the cell about to run.
pub fn fp_load(state: &FpState) {
    // SAFETY: `state` is 528 readable bytes; FP access is enabled at EL1.
    unsafe { rhizo_fp_load(state) }
}

/// Whether the CPU has Privileged Access Never (`ID_AA64MMFR1_EL1.PAN`).
pub fn has_pan() -> bool {
    let mmfr1: u64;
    // SAFETY: reading an ID register has no side effects.
    unsafe { asm!("mrs {}, id_aa64mmfr1_el1", out(reg) mmfr1, options(nomem, nostack)) };
    (mmfr1 >> 20) & 0xf != 0
}

/// Turns on Privileged Access Never where the CPU has it (design D1 of
/// `add-user-access-guards`): EL1 loads and stores to pages EL0 can reach
/// fault. `SCTLR_EL1.SPAN` cleared sets `PSTATE.PAN` on every exception
/// taken to EL1, so it is back on after each return from a cell. (EL1
/// never executes a cell's page: they are mapped `PXN`.)
fn enable_pan() {
    if !has_pan() {
        return;
    }
    // SAFETY: the kernel never loads from or stores to a lower-half address:
    // cell memory is reached through the direct map (`sync_code` cleans
    // caches by direct-map address too), and the entry code touches only
    // per-CPU data, kernel stacks and the `Registers` in the kernel heap.
    // `s3_0_c4_c2_3` is `PAN` (bit 22).
    unsafe {
        asm!(
            "mrs {t}, sctlr_el1",
            "bic {t}, {t}, #(1 << 23)",
            "msr sctlr_el1, {t}",
            "mov {t}, #(1 << 22)",
            "msr s3_0_c4_c2_3, {t}",
            "isb",
            t = out(reg) _,
            options(nostack)
        );
    }
}

/// Whether `PSTATE.PAN` is set on this CPU now.
#[cfg(feature = "ktest")]
pub fn pan_on() -> bool {
    let pan: u64;
    // SAFETY: reading PAN has no side effects (only called when it exists).
    unsafe { asm!("mrs {}, s3_0_c4_c2_3", out(reg) pan, options(nomem, nostack)) };
    pan & (1 << 22) != 0
}

/// Makes the registers EL0 could write and the kernel does not switch trap
/// at EL0, on this CPU (change `reset-user-registers`): a cell would leave
/// its value to the next. Their controls have UNKNOWN reset values. And
/// clears `TPIDRRO_EL0`, which EL0 only reads.
fn close_registers() {
    // SAFETY: `SCTLR_EL1.TSCXT` (bit 20) traps EL0's `SCXTNUM_EL0`; with
    // `EnTP2` (60) clear `TPIDR2_EL0` traps, with `UMA` (9) clear
    // `PSTATE.DAIF`. `MDSCR_EL1.TDCC` (12) traps the debug channel
    // (`DBGDTR_EL0`); the kernel uses no other bit there. EL1 uses none of
    // these registers.
    unsafe {
        asm!(
            "mrs {t}, sctlr_el1",
            "orr {t}, {t}, #(1 << 20)",
            "bic {t}, {t}, #(1 << 60)",
            "bic {t}, {t}, #(1 << 9)",
            "msr sctlr_el1, {t}",
            "mov {t}, #(1 << 12)",
            "msr mdscr_el1, {t}",
            "msr tpidrro_el0, xzr",
            t = out(reg) _,
            options(nostack)
        );
    }
    let dfr0: u64;
    // SAFETY: reading an ID register has no side effects.
    unsafe { asm!("mrs {}, id_aa64dfr0_el1", out(reg) dfr0, options(nomem, nostack)) };
    if !matches!((dfr0 >> 8) & 0xf, 0 | 0xf) {
        // SAFETY: the CPU has a PMUv3; its counters trap at EL0.
        unsafe { asm!("msr pmuserenr_el0, xzr", options(nostack)) };
    }
}

/// Enables FP/SIMD on this CPU for cells (and for the save and load
/// above), PAN, and cells' reads of the virtual counter. The boot CPU calls it through [`init_tags`]; the
/// others once at bring-up, with the boot CPU's `TCR_EL1` (ASID size)
/// already copied.
pub fn init_cpu() {
    enable_pan();
    close_registers();
    // SAFETY: CPACR_EL1.FPEN = 0b11 stops trapping FP/SIMD at EL0 and EL1;
    // the kernel is built without FP instructions, so only cells and the
    // explicit save/load use them. Every other bit is 0: SVE, SME and the
    // permission overlay (`POR_EL0`), whose registers the kernel does not
    // switch, trap (change `reset-user-registers`).
    unsafe { asm!("msr cpacr_el1, {}", "isb", in(reg) 3u64 << 20, options(nostack)) };
    // SAFETY: CNTKCTL_EL1 = EL0VCTEN only: cells may read the virtual
    // counter and its frequency (`CNTVCT_EL0`, `CNTFRQ_EL0`), as on Linux;
    // the physical counter and both timers stay the kernel's. Its reset
    // value is UNKNOWN, so every CPU sets it (design D8 of
    // `add-node-workload`). EL1's own use of the timer is unaffected.
    unsafe { asm!("msr cntkctl_el1, {}", "isb", in(reg) 1u64 << 1, options(nostack)) };
    // SAFETY: SCTLR_EL1.UCT (bit 15) lets EL0 read `CTR_EL0`, and UCI (bit
    // 26) lets it clean and invalidate caches by address (`DC CVAU`,
    // `IC IVAU`) on memory it can read, as on Linux: a JIT makes the code
    // it writes visible this way (design D8 of `node-jit`). Neither gives
    // a cell any state outside its own memory, nor changes how EL1 runs.
    unsafe {
        asm!(
            "mrs {t}, sctlr_el1",
            "orr {t}, {t}, #(1 << 15)",
            "orr {t}, {t}, #(1 << 26)",
            "msr sctlr_el1, {t}",
            "isb",
            t = out(reg) _,
            options(nostack)
        );
    }
    USER_ROOT[index()].store(EMPTY_ROOT.load(Ordering::Relaxed), Ordering::Relaxed);
    if has_e0pd() {
        // SAFETY: TCR_EL1.E0PD1 only makes EL0 accesses to the kernel half
        // (TTBR1) fault, in constant time; the kernel never runs at EL0.
        unsafe {
            asm!(
                "mrs {t}, tcr_el1",
                "orr {t}, {t}, #(1 << 56)",
                "msr tcr_el1, {t}",
                "isb",
                t = out(reg) _,
                options(nostack)
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Meltdown (design D4 of `add-kpti`)
// ---------------------------------------------------------------------------

fn id_field(reg: u64, shift: u32) -> u64 {
    (reg >> shift) & 0xf
}

/// Whether the CPU has FEAT_E0PD (`ID_AA64MMFR2_EL1.E0PD`): EL0 accesses
/// to the kernel half fault in constant time, whatever the TLB holds, which
/// is what KPTI buys elsewhere.
pub fn has_e0pd() -> bool {
    let mmfr2: u64;
    // SAFETY: reading an ID register has no side effects.
    unsafe { asm!("mrs {}, id_aa64mmfr2_el1", out(reg) mmfr2, options(nomem, nostack)) };
    id_field(mmfr2, 60) != 0
}

/// Whether this CPU would need a KPTI trampoline: neither FEAT_E0PD nor
/// `ID_AA64PFR0_EL1.CSV3` (not affected by Meltdown, as every Arm core but
/// Cortex-A75). Rhizo has no trampoline: such a CPU is reported, not
/// protected (`docs/security.md`).
pub fn kpti_needed() -> bool {
    let pfr0: u64;
    // SAFETY: reading an ID register has no side effects.
    unsafe { asm!("mrs {}, id_aa64pfr0_el1", out(reg) pfr0, options(nomem, nostack)) };
    id_field(pfr0, 60) == 0 && !has_e0pd()
}

/// Whether the kernel half is out of reach of cell code: E0PD is on.
#[cfg_attr(
    not(any(feature = "ktest", feature = "bench-cell")),
    allow(dead_code, reason = "read by the tests and the benchmarks")
)]
pub fn kpti() -> bool {
    has_e0pd()
}

/// Nothing to build: cells' tables never hold the kernel half (it lives in
/// `TTBR1_EL1`), and E0PD is set on every CPU by [`init_cpu`].
pub fn init_kpti(_cpus: usize) {}

/// E0PD costs nothing and stays on: nothing to switch. Without it and
/// CSV3, the kernel says that it is not protected.
pub fn set_kpti(on: bool) {
    if on && kpti_needed() {
        use core::fmt::Write;
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(&mut super::console::BootConsole),
            "rhizo: this CPU may be open to Meltdown and has no E0PD: no KPTI"
        );
    }
}

/// Whether a kernel TLB flush leaves stale translations on every CPU: no,
/// AArch64 flushes are broadcast and reach the cell's ASID.
pub fn stale_everywhere() -> bool {
    false
}

/// The kernel half of a cell's root: never used on AArch64
/// ([`CELL_ROOT_HAS_KERNEL_HALF`] is false).
pub fn cell_kernel_half() -> rhizo_mm::paging::PageTable<super::platform::Format> {
    crate::memory::kernel_tables()
}

/// Enables FP/SIMD for cells (and for the save and load above), and 16-bit
/// ASIDs when the CPU has them; returns the highest tag cells may use
/// (65535, or 255 with 8-bit ASIDs). Call once, on the boot CPU, before the
/// others start.
pub fn init_tags() -> u16 {
    init_cpu();
    let mmfr0: u64;
    // SAFETY: reading an ID register has no side effects.
    unsafe { asm!("mrs {}, id_aa64mmfr0_el1", out(reg) mmfr0, options(nomem, nostack)) };
    if (mmfr0 >> 4) & 0xf != 0b0010 {
        return 255;
    }
    // SAFETY: TCR_EL1.AS selects 16-bit ASIDs; no cell translation is cached
    // yet (only ASID 0 was ever used, and it is flushed with everything).
    unsafe {
        asm!(
            "mrs {t}, tcr_el1",
            "orr {t}, {t}, #(1 << 36)",
            "msr tcr_el1, {t}",
            "isb",
            "tlbi vmalle1",
            "dsb nsh",
            "isb",
            t = out(reg) _,
            options(nostack)
        );
    }
    u16::MAX
}

/// Loads `root` with ASID `tag` in this CPU's `TTBR0_EL1`. A tagged switch
/// needs no TLB maintenance (design D6); tag 0 is shared by the empty table
/// and untagged cells, so switching to it drops what ASID 0 had cached.
fn set_user_root(root: u64, tag: u16) {
    let ttbr = root | ((tag as u64) << 48);
    if USER_ROOT[index()].swap(ttbr, Ordering::Relaxed) == ttbr {
        return;
    }
    // SAFETY: TTBR0 maps only the lower half, which the kernel never uses;
    // cell pages are non-global, so their translations are tagged.
    unsafe {
        asm!("dsb ishst", "msr ttbr0_el1, {}", "isb", in(reg) ttbr, options(nostack));
        if tag == 0 {
            asm!("tlbi aside1, xzr", "dsb ish", "isb", options(nostack));
        }
    }
}

/// Runs the cell whose lower-half table is `root`, tagged `tag` (0 =
/// untagged), from `regs` until it makes a system call, is interrupted or
/// faults; `regs` then holds its state at that point.
///
/// `flush` drops the tag's translations before its tables are loaded (on
/// every CPU: the flush is broadcast), so nothing a previous holder of the
/// tag left can be used (design D6 of `add-scheduler`).
pub fn enter_user(root: u64, tag: u16, flush: bool, regs: &mut Registers) -> Trap {
    if flush && tag != 0 {
        // SAFETY: invalidating one ASID only drops cached translations; the
        // tag is not loaded in TTBR0 (its previous holder ended).
        unsafe {
            asm!(
                "dsb ishst",
                "tlbi aside1is, {}",
                "dsb ish",
                "isb",
                in(reg) (tag as u64) << 48,
                options(nostack)
            );
        }
    }
    set_user_root(root, tag);
    // SAFETY: `regs` is a valid, 16-byte aligned frame that lives across the
    // call; the entry code drops to EL0 with only the NZCV flags of the
    // saved state, and the EL0 vectors restore the kernel stacks and
    // callee-saved registers before returning here.
    let vector = unsafe { rhizo_enter_cell(regs) };
    let (esr, far): (u64, u64);
    // SAFETY: reading the syndrome registers of the exception just taken.
    unsafe {
        asm!("mrs {}, esr_el1", "mrs {}, far_el1", out(reg) esr, out(reg) far, options(nomem, nostack));
    }
    if vector == 8 && (esr >> 26) & 0x3f == 0x15 {
        return Trap::Syscall;
    }
    if vector == 8 && (esr >> 26) & 0x3f == 0x07 {
        return Trap::FpUnavailable;
    }
    if vector == 9 {
        if super::pmu::is_sample(super::irq::acknowledge()) {
            super::pmu::rearm();
            return Trap::Sample;
        }
        return Trap::Interrupt;
    }
    Trap::Fault(UserFault(Aarch64Exception {
        esr,
        far,
        elr: regs.pc,
        stack_guard: (0, 0),
    }))
}

/// Drops the translations of a cell that keeps running (its permissions
/// shrank, as after a fork).
pub fn flush_user(root: u64, tag: u16) {
    release_user(root, tag);
}

/// Points this CPU's `TTBR0_EL1` back at the empty table, keeping the
/// cell's translations (another CPU may run it next; design D4 of
/// `add-smp-scheduling`). Nothing is flushed: the empty table maps nothing,
/// and entering an untagged cell drops ASID 0 anyway.
pub fn leave_user() {
    let empty = EMPTY_ROOT.load(Ordering::Relaxed);
    if USER_ROOT[index()].swap(empty, Ordering::Relaxed) != empty {
        // SAFETY: TTBR0 maps only the lower half, which the kernel never
        // uses; the empty table maps nothing.
        unsafe { asm!("msr ttbr0_el1, {}", "isb", in(reg) empty, options(nostack)) };
    }
}

/// Points `TTBR0_EL1` back at the empty table and drops every translation
/// of the cell tagged `tag`: call before freeing its tables and its tag.
pub fn release_user(_root: u64, tag: u16) {
    set_user_root(EMPTY_ROOT.load(Ordering::Relaxed), 0);
    if tag != 0 {
        // SAFETY: invalidating one ASID only drops cached translations.
        unsafe {
            asm!(
                "dsb ishst",
                "tlbi aside1is, {}",
                "dsb ish",
                "isb",
                in(reg) (tag as u64) << 48,
                options(nostack)
            );
        }
    }
}

/// Makes code written through the data side (a loaded cell image at the
/// direct-map address `virt`) visible to instruction fetch.
pub fn sync_code(virt: u64, len: u64) {
    let ctr: u64;
    // SAFETY: reading the cache type register has no side effects.
    unsafe { asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack)) };
    let line = 4 << ((ctr >> 16) & 0xf); // DminLine: log2 of words
    let mut at = virt & !(line - 1);
    while at < virt + len {
        // SAFETY: cleaning a cache line of mapped memory has no other effect.
        unsafe { asm!("dc cvau, {}", in(reg) at, options(nostack)) };
        at += line;
    }
    // SAFETY: invalidating the instruction cache only drops cached lines.
    unsafe { asm!("dsb ish", "ic ialluis", "dsb ish", "isb", options(nostack)) };
}

/// Loads the lower-half table `root` in `TTBR0_EL1`, untagged: for the
/// self-checks that touch a user page from the kernel.
#[cfg(feature = "ktest")]
pub fn load_tables(root: u64) {
    set_user_root(root, 0);
}

/// The CPU features the kernel gives cells (change `add-cpu-profile`):
/// what `AT_HWCAP` carries, the same on every AArch64 host.
pub fn cpu_features() -> Features {
    Features::of_hwcap(MACHINE.hwcap(), 0)
}

/// Whether the kernel can hide features from cells: always, as cells
/// learn them only from `AT_HWCAP` and the ID registers the kernel answers.
pub fn can_hide() -> bool {
    true
}

/// Sets up this CPU for a cell that does (`hide`) or does not hide
/// features: nothing to do, the kernel answers every ID register read.
#[inline(always)]
pub fn cpu_view(_hide: impl FnOnce() -> bool) {}
