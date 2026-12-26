//! Running cell code in ring 3: entry, return on `SYSCALL` or an exception,
//! and the CR3 switch (design decision D4). The entry code is in `cpu.rs`.

use super::cpu::{index, read_cr2, wrmsr};
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use rhizo_cell::cpu::{Features, Seen};
use rhizo_cell::{FpState, Registers};
use rhizo_core::exception::{self, ExceptionInfo};
use rhizo_core::smp::MAX_CPUS;
use rhizo_hal::Console;

const FS_BASE: u32 = 0xC000_0100;
/// Bit 31: the CPU can fault on `CPUID` at CPL > 0.
const PLATFORM_INFO: u32 = 0xce;
/// Bit 0: `CPUID` at CPL > 0 faults.
const MISC_FEATURES_ENABLES: u32 = 0x140;
/// The general-protection exception, which `CPUID` raises under faulting.
const GENERAL_PROTECTION: u8 = 13;
/// `Registers::gpr` indices.
const RAX: usize = 0;
const RBX: usize = 1;
const RCX: usize = 2;
const RDX: usize = 3;

/// ELF machine of cell executables.
pub const MACHINE: rhizo_cell::elf::Machine = rhizo_cell::elf::Machine::X86_64;
/// System-call convention of cells.
pub const ABI: rhizo_abi::Arch = rhizo_abi::Arch::X86_64;
/// Whether a cell's root table must carry the kernel half: yes, CR3 holds a
/// single hierarchy for both halves.
pub const CELL_ROOT_HAS_KERNEL_HALF: bool = true;
/// Whether a TLB flush reaches every CPU: no, `INVLPG` and CR3 loads act
/// on this CPU only.
pub const TLB_FLUSH_IS_BROADCAST: bool = false;

unsafe extern "C" {
    fn rhizo_enter_cell(regs: *mut Registers, sysret: u64) -> u64;
    fn rhizo_enter_cell_kpti(regs: *mut Registers, sysret: u64) -> u64;
    fn rhizo_enter_cell_clear(regs: *mut Registers, sysret: u64) -> u64;
    fn rhizo_enter_cell_kpti_clear(regs: *mut Registers, sysret: u64) -> u64;
}

/// Why a cell stopped running.
#[derive(Debug, Clone, Copy)]
pub enum Trap {
    /// `SYSCALL`: the system call is in the saved registers.
    Syscall,
    /// An interrupt (the end of its time slice): the cell can be resumed.
    Interrupt,
    /// The sampling interrupt of the performance counters (spec
    /// `profiling`): `pc` of the saved registers is the sample; resume.
    Sample,
    /// The first FP/SIMD instruction of a thread that had not used them
    /// (`#NM`, see [`fp_trap`]): load its state and resume.
    FpUnavailable,
    /// An exception: the cell cannot continue.
    Fault(UserFault),
}

/// An exception raised by cell code.
#[derive(Debug, Clone, Copy)]
pub struct UserFault(ExceptionInfo);

impl UserFault {
    /// The address of an access to a page that is not mapped (a page fault
    /// with the present bit clear), if that is what it was.
    pub fn missing_page(&self) -> Option<u64> {
        let info = &self.0;
        (info.vector == exception::PAGE_FAULT && info.error_code & 1 == 0)
            .then_some(info.fault_address)
            .flatten()
    }

    /// The address of a write refused by permissions (a page fault with the
    /// present and write bits set), if that is what it was: possibly a
    /// copy-on-write page.
    pub fn write_denied(&self) -> Option<u64> {
        let info = &self.0;
        (info.vector == exception::PAGE_FAULT && info.error_code & 0b11 == 0b11)
            .then_some(info.fault_address)
            .flatten()
    }

    /// The address of an instruction fetch refused by permissions (a page
    /// fault with the present and instruction-fetch bits set), if that is
    /// what it was: possibly a write-or-execute page that is writing
    /// (change `node-jit`).
    pub fn exec_denied(&self) -> Option<u64> {
        let info = &self.0;
        (info.vector == exception::PAGE_FAULT && info.error_code & 0b1_0001 == 0b1_0001)
            .then_some(info.fault_address)
            .flatten()
    }

    /// Whether the kernel answered the fault by emulating the instruction:
    /// a `CPUID` (`0F A2`) of a cell whose profile hides features, which
    /// runs with CPUID faulting and so raises `#GP(0)` (design D3 of
    /// `add-cpu-profile`). The kernel runs `CPUID` for the cell's leaf and
    /// subleaf, masks the answer to the profile, and the cell resumes after
    /// the instruction. `seen` gives what the profile shows, asked only for
    /// such a fault; `insn` reads the instruction at an address of the
    /// cell.
    pub fn emulate(
        &self,
        regs: &mut Registers,
        seen: impl FnOnce() -> Seen,
        insn: impl FnOnce(u64) -> Option<u32>,
    ) -> bool {
        let info = &self.0;
        if info.vector != GENERAL_PROTECTION
            || info.error_code != 0
            || insn(info.rip).is_none_or(|w| w as u16 != 0xa20f)
        {
            return false;
        }
        let (leaf, sub) = (regs.gpr[RAX] as u32, regs.gpr[RCX] as u32);
        let r = core::arch::x86_64::__cpuid_count(leaf, sub);
        let r = [r.eax, r.ebx, r.ecx, r.edx];
        let out = match seen().features {
            Some(seen) => rhizo_cell::cpu::cpuid(leaf, sub, r, seen),
            // Faulting a cell that hides features left on this CPU
            // ([`cpu_view`]): the answer in full, and no more faults.
            None => {
                set_cpuid_faulting(false);
                r
            }
        };
        for (reg, value) in [RAX, RBX, RCX, RDX].into_iter().zip(out) {
            regs.gpr[reg] = value as u64;
        }
        regs.pc = info.rip + 2;
        true
    }

    /// The signal this fault raises (change `add-signals`, design D7);
    /// `None` if it raises none. No syndrome: that is AArch64's.
    pub fn signal(&self) -> Option<(exception::FaultSignal, Option<u64>)> {
        self.0.signal().map(|s| (s, None))
    }

    /// Prints `cell N killed: <report>`.
    pub fn report(&self, console: &mut impl Console, cell: u32) {
        exception::report_cell_exception(console, cell, &self.0);
    }
}

/// CR3 value (root and PCID) when a cell last ran on each CPU, and whether
/// PCIDs are on.
static USER_CR3: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
/// Whether each CPU's `SYSCALL` goes to the entry with KPTI (set as it
/// enters a cell after [`set_kpti`]; off the path of every other entry).
static KPTI_ENTRY: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];
static PCID: AtomicBool = AtomicBool::new(false);
static INVPCID: AtomicBool = AtomicBool::new(false);
/// FS base last written on each CPU (skipping the write when it does not
/// change). What the register holds may differ while one cell keeps the
/// CPU: ring 3 changes the base by loading FS.
static LAST_FS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(u64::MAX) }; MAX_CPUS];
/// CR3 bit 63 with PCIDs on: keep the translations of the new PCID.
const NO_FLUSH: u64 = 1 << 63;

/// Whether `CR0.TS` is set on each CPU: the next FP/SIMD instruction
/// raises `#NM`.
static FP_TRAPS: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];

/// Makes FP/SIMD use trap (`CR0.TS`, `#NM`) or not on this CPU, writing CR0
/// only when that changes.
pub fn fp_trap(enable: bool) {
    if FP_TRAPS[index()].swap(enable, Ordering::Relaxed) == enable {
        return;
    }
    // SAFETY: CR0.TS only makes FP/SIMD instructions raise #NM; the kernel
    // uses none except `fp_save`/`fp_load`, which clear it first.
    unsafe {
        if enable {
            asm!("mov {t}, cr0", "or {t}, 8", "mov cr0, {t}", t = out(reg) _, options(nostack));
        } else {
            asm!("clts", options(nostack));
        }
    }
}

/// Whether FP/SIMD use traps on this CPU now ([`fp_trap`]).
#[cfg(feature = "ktest")]
pub fn fp_trapping() -> bool {
    FP_TRAPS[index()].load(Ordering::Relaxed)
}

/// Saves the FP/SIMD registers (the kernel never uses them, so they hold the
/// state of the cell that last ran), leaving FP/SIMD trapping as it was:
/// the kernel ties it to who owns the registers (design D1 of
/// `lazy-fp-switch`).
pub fn fp_save(state: &mut FpState) {
    let trapping = FP_TRAPS[index()].load(Ordering::Relaxed);
    if trapping {
        fp_trap(false);
    }
    // SAFETY: `state` is 16-byte aligned and at least 512 bytes; SSE is
    // enabled by `init_tags`.
    unsafe { asm!("fxsave64 [{}]", in(reg) state, options(nostack)) };
    if trapping {
        fp_trap(true);
    }
}

/// Whether `FXRSTOR` keeps the x87 `FOP`, `FIP` and `FDP` of whatever ran
/// before ([`fxsave_leaks`]), set once by [`init_tags`].
static FXSAVE_LEAK: AtomicBool = AtomicBool::new(false);
/// What the x87 load before `FXRSTOR` reads where it leaks: its address,
/// and that instruction's, are all a cell can find of the kernel there.
static FP_SCRUB: u32 = 0;

/// Whether this CPU's `FXRSTOR` leaves the x87 last-instruction opcode,
/// instruction pointer and data pointer as they were: AMD and Hygon CPUs
/// that do not report `XSAVEERPTR` (`CPUID.8000_0008:EBX[2]`), unless the
/// image has an exception pending, as Linux decides; and QEMU's emulation
/// (TCG), which reports `XSAVEERPTR` yet never loads them (design D1 of
/// `scrub-x87-pointers`).
fn fxsave_leaks() -> bool {
    use core::arch::x86_64::__cpuid;
    let errptr =
        __cpuid(0x8000_0000).eax >= 0x8000_0008 && __cpuid(0x8000_0008).ebx & (1 << 2) != 0;
    (amd_like() && !errptr) || tcg()
}

/// Whether the CPU is QEMU's emulation: the hypervisor bit
/// (`CPUID.1:ECX[31]`) and the signature `TCGTCGTCGTCG` at `0x4000_0000`.
fn tcg() -> bool {
    use core::arch::x86_64::__cpuid;
    if __cpuid(1).ecx & (1 << 31) == 0 {
        return false;
    }
    let sig = __cpuid(0x4000_0000);
    // "TCGT", "CGTC", "GTCG"
    [sig.ebx, sig.ecx, sig.edx] == [0x5447_4354, 0x4354_4743, 0x4743_5447]
}

/// Whether the x87 pointers are scrubbed before each load ([`fxsave_leaks`]
/// on the boot CPU).
#[cfg_attr(not(feature = "ktest"), allow(dead_code, reason = "read by the tests"))]
pub fn fp_scrubs() -> bool {
    FXSAVE_LEAK.load(Ordering::Relaxed)
}

/// Loads the FP/SIMD registers for the cell about to run, leaving FP/SIMD
/// trapping as it was, like [`fp_save`] (enable it first to load for a
/// thread that runs with FP/SIMD: no `CR0` write is then undone; design D1
/// of `lazy-fp-switch`). Where `FXRSTOR` would keep the previous owner's
/// x87 pointers, an x87 load of a kernel value first replaces them (design
/// D2 of `scrub-x87-pointers`).
pub fn fp_load(state: &FpState) {
    let trapping = FP_TRAPS[index()].load(Ordering::Relaxed);
    if trapping {
        fp_trap(false);
    }
    if FXSAVE_LEAK.load(Ordering::Relaxed) {
        // SAFETY: CR0.TS is clear and x87 enabled; `fnclex` drops pending
        // exceptions and comes first: with CR0.NE, `emms` or `fild` before
        // it would raise, in the kernel, an error the previous cell left
        // pending. `emms` empties the x87 stack so the push of `fild`
        // cannot overflow, and `FP_SCRUB` is a kernel static, always
        // mapped. Only x87 state changes, and `FXRSTOR` below replaces all
        // of it but the pointers.
        unsafe {
            asm!(
                "fnclex",
                "emms",
                "fild dword ptr [{}]",
                in(reg) &FP_SCRUB,
                options(nostack, readonly, preserves_flags)
            )
        };
    }
    // SAFETY: as for `fp_save`; `FXRSTOR` only loads valid images (reserved
    // MXCSR bits are cleared by the kernel's initial image and cannot be set
    // by a cell without faulting in `LDMXCSR` first).
    unsafe { asm!("fxrstor64 [{}]", in(reg) state, options(nostack)) };
    if trapping {
        fp_trap(true);
    }
}

/// Enables UMIP, SMEP and SMAP, and PCIDs where cells take tags
/// ([`takes_tags`]); returns the highest tag cells may use (4095), or 0
/// without PCIDs (every switch flushes). Call once, on the boot CPU, before
/// the others start.
pub fn init_tags(asked: bool) -> u16 {
    enable_user_guards();
    FXSAVE_LEAK.store(fxsave_leaks(), Ordering::Relaxed);
    init_cpu_features();
    #[cfg(feature = "ktest")]
    let takes = match turn() {
        1 | 2 => false,
        _ => asked || core::arch::x86_64::__cpuid(1).ecx & (1 << 17) != 0,
    };
    #[cfg(not(feature = "ktest"))]
    let takes = asked && core::arch::x86_64::__cpuid(1).ecx & (1 << 17) != 0;
    if !takes {
        return 0;
    }
    enable_pcid();
    INVPCID.store(has_invpcid(), Ordering::Relaxed);
    PCID.store(true, Ordering::Relaxed);
    4095
}

/// Which kind of boot this is, so that all run on one machine: 0 as it is,
/// 1 without tags nor KPTI, 2 without tags, 3 with everything flushed (CR4) at
/// a flushing entry, 4 the same without KPTI, 5 without KPTI, 6 with the
/// change and without KPTI, 7 with everything dropped by
/// `INVPCID` there, 8 with the change, 9 with no tag given twice.
#[cfg(feature = "ktest")]
pub fn turn() -> u64 {
    static TURN: AtomicU64 = AtomicU64::new(0);
    let Some(kinds) = option_env!("RHIZO_TURNS") else {
        return 0;
    };
    // SAFETY: reading the time stamp counter has no side effects.
    let now = unsafe { core::arch::x86_64::_rdtsc() } >> 4;
    let kind = kinds.as_bytes()[now as usize % kinds.len()] - b'0';
    let _ = TURN.compare_exchange(0, kind as u64 | 16, Ordering::Relaxed, Ordering::Relaxed);
    TURN.load(Ordering::Relaxed) & 15
}

/// Whether this boot has the change.
pub fn protected() -> bool {
    #[cfg(feature = "ktest")]
    return matches!(turn(), 6 | 8);
    #[cfg(not(feature = "ktest"))]
    false
}

/// Whether this boot tags translations.
#[cfg(feature = "ktest")]
pub fn tags_on() -> bool {
    PCID.load(Ordering::Relaxed)
}

/// Sets up a secondary CPU like [`init_tags`] did the boot CPU: UMIP, SMEP
/// and SMAP, and PCIDs if the boot CPU uses them.
pub fn init_cpu() {
    enable_user_guards();
    if PCID.load(Ordering::Relaxed) {
        enable_pcid();
    }
}

/// CR4.UMIP (bit 11), CR4.SMEP (bit 20) and CR4.SMAP (bit 21), for the
/// features CPUID lists.
const UMIP: u64 = 1 << 11;
const SMEP: u64 = 1 << 20;
const SMAP: u64 = 1 << 21;

/// The CR4 guards this CPU has: UMIP (`CPUID.7.0:ECX[2]`), SMEP (`EBX[7]`)
/// and SMAP (`EBX[20]`).
pub fn user_guards() -> u64 {
    if core::arch::x86_64::__cpuid(0).eax < 7 {
        return 0;
    }
    let r = core::arch::x86_64::__cpuid_count(7, 0);
    let has = |bit: bool, guard| if bit { guard } else { 0 };
    has(r.ecx & (1 << 2) != 0, UMIP)
        | has(r.ebx & (1 << 7) != 0, SMEP)
        | has(r.ebx & (1 << 20) != 0, SMAP)
}

/// Whether the CPU has UMIP.
#[cfg(feature = "ktest")]
pub fn has_umip() -> bool {
    user_guards() & UMIP != 0
}

/// Turns on SMEP (ring 0 never executes a user page), SMAP (ring 0 never
/// reads or writes one; design D1 of `add-user-access-guards`) and UMIP
/// (ring 3 reads neither the addresses of the kernel's descriptor tables
/// nor which CPU it runs on; `own-cpu-state`) where the CPU has them.
fn enable_user_guards() {
    let guards = user_guards();
    if guards == 0 {
        return;
    }
    // SAFETY: the kernel never executes, reads or writes a lower-half
    // address: cell memory is reached through the direct map, and the entry
    // code touches only per-CPU data, kernel stacks and the `Registers` in
    // the kernel heap. RFLAGS.AC, which would lift SMAP, is cleared on every
    // entry from a cell (SFMASK for SYSCALL, `popfq` for exceptions). UMIP
    // is about ring 3 alone.
    unsafe {
        asm!(
            "mov {t}, cr4",
            "or {t}, {bits}",
            "mov cr4, {t}",
            t = out(reg) _,
            bits = in(reg) guards,
            options(nostack)
        );
    }
}

/// The guards turned on in CR4 on this CPU.
#[cfg(feature = "ktest")]
pub fn user_guards_on() -> u64 {
    let cr4: u64;
    // SAFETY: reading CR4 has no side effects.
    unsafe { asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags)) };
    cr4 & (UMIP | SMEP | SMAP)
}

/// Whether `CPUID` lists `INVPCID`.
fn has_invpcid() -> bool {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    __cpuid(0).eax >= 7 && __cpuid_count(7, 0).ebx & (1 << 10) != 0
}

fn enable_pcid() {
    // SAFETY: CR4.PCIDE may be set while CR3 holds PCID 0, as it does (the
    // kernel's tables are loaded with no PCID bits).
    unsafe {
        asm!(
            "mov {t}, cr4",
            "or {t}, {bit}",
            "mov cr4, {t}",
            t = out(reg) _,
            bit = const 1u64 << 17,
            options(nostack)
        );
    }
}

/// RFLAGS trap flag: the CPU traps after each instruction.
const TF: u64 = 1 << 8;

/// RFLAGS direction flag (string instructions run backwards) and
/// alignment-check flag (also lifts SMAP in ring 0).
const DF: u64 = 1 << 10;
const AC: u64 = 1 << 18;

/// The kernel's own RFLAGS.
fn kernel_flags() -> u64 {
    let flags: u64;
    // SAFETY: `pushfq; pop` only reads RFLAGS (through the stack).
    unsafe { asm!("pushfq", "pop {}", out(reg) flags, options(preserves_flags)) };
    flags
}

fn load_cr3(value: u64) {
    #[cfg(feature = "ktest")]
    owed::NOW[index()].store(value & 0x000f_ffff_ffff_f000, Ordering::SeqCst);
    // SAFETY: every value loaded is a cell root (sharing the kernel half) or
    // the kernel's own tables, so the kernel keeps running unchanged.
    unsafe { asm!("mov cr3, {}", in(reg) value, options(nostack, preserves_flags)) };
}

/// Runs the cell whose root table is `root`, tagged `tag` (PCID; 0 =
/// untagged), from `regs` until it makes a system call, is interrupted or
/// faults; `regs` then holds its state at that point.
///
/// `flush` drops the tag's translations on this CPU as the cell's tables
/// are loaded, so nothing a previous holder of the tag left (or that was
/// cached again while it was being released), and nothing stale from
/// before the cell's translations shrank on another CPU, can be used
/// (design D6 of `add-scheduler`, D5 of `add-smp-scheduling`).
pub fn enter_user(root: u64, tag: u16, flush: bool, regs: &mut Registers) -> Trap {
    let cr3 = root | tag as u64;
    let cpu = index();
    // One test of what this CPU needs on the way (design D2 of `add-kpti`,
    // D5 of `contain-speculation`): each case has its own copy of the entry
    // code, and this path is the one from before.
    let needs = NEEDS.load(Ordering::Relaxed);
    #[cfg(feature = "ktest")]
    {
        let last = LAST_CR3[cpu].swap(cr3, Ordering::Relaxed);
        if flush || last != cr3 {
            switched(cpu, cr3, tag, flush);
        }
        let drops = match turn() {
            7 => Some(2u64),
            _ => None,
        };
        if let Some(drops) = drops.filter(|_| flush && tag != 0) {
            drop_by_invpcid(drops, tag);
        }
        if flush && matches!(turn(), 3 | 4) {
            super::cpu::flush_all();
        }
    }
    #[cfg(feature = "ktest")]
    let on = {
        owed::entering(cpu, tag, flush);
        // With KPTI the entry code loads the cell's tables, and the
        // kernel's again on the way back.
        owed::NOW[cpu].swap(root, Ordering::SeqCst)
    };
    let vector = if needs != 0 {
        enter_with_needs(needs, cpu, cr3, tag, flush, regs)
    } else {
        let sysret = load_cell(cpu, cr3, tag, flush, regs);
        // SAFETY: `regs` lives across the call; the entry code returns to
        // ring 3 with user selectors and only the user flags, and comes back
        // through the SYSCALL entry or a ring-3 exception, which restore the
        // kernel stack and callee-saved registers.
        unsafe { rhizo_enter_cell(regs, sysret as u64) }
    };
    #[cfg(feature = "ktest")]
    if kpti() {
        owed::NOW[cpu].store(on, Ordering::SeqCst);
    }
    debug_assert_eq!(
        kernel_flags() & (DF | AC),
        0,
        "the kernel runs with a cell's direction or alignment-check flag"
    );
    #[cfg(feature = "ktest")]
    ENTERED[cpu][match vector {
        256 => 0,
        32.. => 1,
        _ => 2,
    }]
    .fetch_add(1, Ordering::Relaxed);
    if vector == 256 {
        return Trap::Syscall;
    }
    let vector = vector as u8;
    if vector == 7 {
        return Trap::FpUnavailable;
    }
    if vector == super::irq::TIMER_VECTOR || vector == super::irq::WAKE_VECTOR {
        super::irq::acknowledge();
        return Trap::Interrupt;
    }
    if vector == super::irq::SAMPLE_VECTOR {
        super::pmu::rearm();
        super::irq::acknowledge();
        return Trap::Sample;
    }
    if vector == super::irq::SPURIOUS_VECTOR {
        return Trap::Interrupt;
    }
    Trap::Fault(UserFault(ExceptionInfo {
        vector,
        // Written by the trap path just before returning.
        error_code: super::cpu::trap_error(),
        rip: regs.pc,
        fault_address: (vector == exception::PAGE_FAULT).then(read_cr2),
    }))
}

/// The last loads of a cell's tables: CR3, and in bit 62 whether it flushed.
#[cfg(feature = "ktest")]
pub static SWITCHES: [AtomicU64; 256] = [const { AtomicU64::new(0) }; 256];
/// How many loads there were.
#[cfg(feature = "ktest")]
pub static SWITCHED: AtomicU64 = AtomicU64::new(0);
/// The last two tables each of the first tags was flushed for.
#[cfg(feature = "ktest")]
pub static HELD_BY: [[AtomicU64; 2]; 64] = [const { [const { AtomicU64::new(0) }; 2] }; 64];

/// What [`as_cell`] drops before it looks.
#[cfg(feature = "ktest")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Drops {
    Nothing,
    Page,
    Tag,
}

/// Reads the mapped page at `virt` as the cell with tables `root` and tag
/// `tag` sees it from this CPU, through the translations it kept but what
/// `drops` says; with `mark`, writes that at its start afterwards.
#[cfg(feature = "ktest")]
pub fn as_cell(
    root: u64,
    tag: u16,
    drops: Drops,
    virt: u64,
    out: &mut [u8],
    mark: Option<[u8; 16]>,
) {
    use rhizo_hal::PhysicalMemory;
    // With KPTI the cell's tables lack the kernel: a root with both halves.
    static JOINED: AtomicU64 = AtomicU64::new(0);
    if JOINED.load(Ordering::Relaxed) == 0 {
        let frame = crate::memory::with_frames(|f| f.alloc()).flatten();
        JOINED.store(frame.expect("a frame"), Ordering::Relaxed);
    }
    let joined = JOINED.load(Ordering::Relaxed);
    let mut mem = crate::memory::DirectMap;
    let kernel = crate::memory::kernel_tables().root();
    for i in 0..512 {
        let from = if i < 256 { root } else { kernel };
        let entry = mem.read_u64(from + i * 8);
        mem.write_u64(joined + i * 8, entry);
    }
    let pcid = PCID.load(Ordering::Relaxed);
    let keep = if drops != Drops::Tag && pcid && tag != 0 {
        NO_FLUSH
    } else {
        0
    };
    let old: u64;
    // SAFETY: reading CR3 has no side effects.
    unsafe { asm!("mov {}, cr3", out(reg) old, options(nomem, nostack, preserves_flags)) };
    load_cr3(joined | tag as u64 | keep);
    // SAFETY: the caller found the page mapped in these tables, which share
    // the kernel half, and writable if it marks it; interrupts are masked,
    // and SMAP is lifted (where the CPU has it) for these accesses alone.
    unsafe {
        if drops == Drops::Page {
            asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags));
        }
        let smap = user_guards() & SMAP != 0;
        if smap {
            asm!("stac", options(nostack));
        }
        for (i, b) in out.iter_mut().enumerate() {
            *b = core::ptr::read_volatile((virt + i as u64) as *const u8);
        }
        for (i, b) in mark.iter().flatten().enumerate() {
            core::ptr::write_volatile((virt + i as u64) as *mut u8, *b);
        }
        if smap {
            asm!("clac", options(nostack));
        }
    }
    load_cr3(old | if pcid { NO_FLUSH } else { 0 });
}

/// System calls of each cell, by identifier modulo 64.
#[cfg(feature = "ktest")]
pub static CALLS: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];

#[cfg(feature = "ktest")]
static LAST_CR3: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

#[cfg(feature = "ktest")]
fn switched(cpu: usize, cr3: u64, tag: u16, flush: bool) {
    let n = SWITCHED.fetch_add(1, Ordering::Relaxed);
    SWITCHES[n as usize % 256].store(
        cr3 | (flush as u64) << 62 | (cpu as u64) << 56,
        Ordering::Relaxed,
    );
    if let Some([now, before]) = HELD_BY.get(tag as usize)
        && now.load(Ordering::Relaxed) != cr3
    {
        before.store(now.swap(cr3, Ordering::Relaxed), Ordering::Relaxed);
    }
}

/// `INVPCID` of type `drops`: 1 the translations of `tag`, 2 everything.
#[cfg(feature = "ktest")]
fn drop_by_invpcid(drops: u64, tag: u16) {
    let what: [u64; 2] = [tag as u64, 0];
    // SAFETY: INVPCID only drops translations; the CPUs these boots run on
    // have it.
    unsafe {
        asm!(
            "invpcid {}, [{}]",
            in(reg) drops,
            in(reg) what.as_ptr(),
            options(nostack, readonly, preserves_flags)
        )
    };
}

/// Loads the cell's tables, without KPTI, and says whether `SYSRETQ` can
/// return to it.
#[inline(always)]
fn load_cell(cpu: usize, cr3: u64, tag: u16, flush: bool, regs: &Registers) -> bool {
    let other = USER_CR3[cpu].swap(cr3, Ordering::Relaxed) != cr3 || flush;
    if other {
        // `set_kpti` puts every CPU on the kernel's tables: the first
        // entry after it comes here and points `SYSCALL` at the entry
        // without KPTI.
        if KPTI_ENTRY[cpu].swap(false, Ordering::Relaxed) {
            super::cpu::set_syscall_entry(false);
        }
        let keep = PCID.load(Ordering::Relaxed) && tag != 0 && !flush;
        if !keep {
            drop_all();
        }
        load_cr3(if keep { cr3 | NO_FLUSH } else { cr3 });
    }
    prepare_entry(cpu, other, regs)
}

/// Drops every translation of this CPU, whatever its tag, before a cell's
/// tables are loaded with a tag that another cell may have had or with
/// rights that shrank: dropping that tag alone is not relied on (change
/// `drop-all-on-reuse`). Without PCIDs, the load itself drops them all.
#[inline(never)]
fn drop_all() {
    if !PCID.load(Ordering::Relaxed) || (cfg!(feature = "ktest") && !protected()) {
        return;
    }
    if !INVPCID.load(Ordering::Relaxed) {
        return super::cpu::flush_all();
    }
    let unused = [0u64; 2];
    // SAFETY: the CPU has `INVPCID`; type 2 reads its descriptor, which must
    // be zero, and only drops cached translations.
    unsafe {
        asm!(
            "invpcid {}, [{}]",
            in(reg) 2u64,
            in(reg) unused.as_ptr(),
            options(nostack, readonly, preserves_flags)
        );
    }
}

/// [`enter_user`] on a CPU that needs KPTI, its buffers cleared on the way
/// back, or both. With KPTI the cell's CR3 is loaded by the entry code,
/// last, and the kernel's first on the way back. Kept apart so the path of
/// a CPU that needs nothing stays as it was.
#[cold]
#[inline(never)]
fn enter_with_needs(
    needs: u8,
    cpu: usize,
    cr3: u64,
    tag: u16,
    flush: bool,
    regs: &mut Registers,
) -> u64 {
    let kpti = needs & KPTI != 0;
    let sysret = if kpti {
        if !KPTI_ENTRY[cpu].swap(true, Ordering::Relaxed) {
            super::cpu::set_syscall_entry(true);
        }
        // An untagged cell shares PCID 0 with the kernel: its CR3 always
        // flushes it, so no kernel translation stays cached while it runs.
        let keep = PCID.load(Ordering::Relaxed) && tag != 0 && !flush;
        let cr3 = if keep { cr3 | NO_FLUSH } else { cr3 };
        let other = super::cpu::PERCPU.0[cpu].replace_user_cr3(cr3) || flush;
        if other && !keep {
            drop_all();
        }
        prepare_entry(cpu, other, regs)
    } else {
        load_cell(cpu, cr3, tag, flush, regs)
    };
    let enter = match (kpti, needs & CLEARING != 0) {
        (true, false) => rhizo_enter_cell_kpti,
        (true, true) => rhizo_enter_cell_kpti_clear,
        (false, _) => rhizo_enter_cell_clear,
    };
    // SAFETY: as in `enter_user`; with KPTI, through the entry pages and
    // the cell's tables, which map them.
    unsafe { enter(regs, sysret as u64) }
}

/// Loads the cell's thread pointer and says whether `SYSRETQ` can return
/// to it. `other`: this CPU may have run another cell since it last ran
/// this one, whose segment registers go first (change
/// `reset-user-registers`). Another cell on this CPU means another CR3
/// value, or a new holder of the same one, which flushes at its first
/// entry on each CPU: so the callers' tests miss none.
#[inline(always)]
fn prepare_entry(cpu: usize, other: bool, regs: &Registers) -> bool {
    // SYSRETQ loads RIP from RCX and RFLAGS from R11, so it restores exactly
    // what IRETQ would when they already hold those values, as after a
    // system call. Threads of a cell share CR3, so this is a property of
    // the registers entered, not of the last exit (design D9 of
    // `add-threads`). It also needs a canonical lower-half RIP (else it
    // faults in ring 0). And TF clear: SYSRETQ traps before the cell's next
    // instruction, IRETQ after it, so a cell back from its handler of that
    // trap would never run the instruction.
    let sysret = regs.pc < 0x0000_8000_0000_0000
        && regs.gpr[2] == regs.pc
        && regs.gpr[10] == regs.flags
        && regs.flags & !(0xdd5 & !TF) == 0x202;
    if other && segments_loaded() {
        clear_segments();
    }
    // The last cell may have moved the FS base without a trace: loading null
    // leaves FS as it was and clears the base on most CPUs. But every segment
    // it can load starts at 0, so the base is what was written or 0, and a
    // thread pointer of 0 needs no write (design D1 of
    // `cheaper-register-reset`).
    let moved = other && regs.tls != 0;
    if LAST_FS[cpu].swap(regs.tls, Ordering::Relaxed) != regs.tls || moved {
        // SAFETY: the FS base is the cell's thread pointer; the kernel does
        // not use FS.
        unsafe { wrmsr(FS_BASE, regs.tls) };
    }
    sysret
}

/// Whether DS, ES, FS or GS holds anything but null. Reading them is nearly
/// free; loading the four took 40 to 230 ns on the CPUs measured.
#[inline(always)]
fn segments_loaded() -> bool {
    let (ds, es, fs, gs): (u32, u32, u32, u32);
    // SAFETY: reading the selectors has no side effects.
    unsafe {
        asm!(
            "mov {:e}, ds",
            "mov {:e}, es",
            "mov {:e}, fs",
            "mov {:e}, gs",
            out(reg) ds,
            out(reg) es,
            out(reg) fs,
            out(reg) gs,
            options(nomem, nostack, preserves_flags)
        );
    }
    (ds | es | fs | gs) != 0
}

/// Loads null in DS, ES, FS and GS, which ring 3 can load and the entry
/// code neither saves nor restores: the next cell on this CPU would read
/// them, and run on the FS base they set. The FS base must be written after
/// this. The user GS base is 0 already: ring 3 can only load it from the
/// GDT, whose data segments all start at 0.
#[inline(always)]
fn clear_segments() {
    // SAFETY: null is valid in these registers at any privilege, and the
    // kernel uses none but GS, for its base: `SWAPGS` puts that aside while
    // the selector loads (which may clear the base in use) and back.
    // Interrupts are masked, so nothing that returns runs in between. A
    // non-maskable interrupt or a machine check there stops the machine, as
    // anywhere in the kernel, though its report may be lost: it runs on the
    // cell's GS base. A handler that returned to the kernel would have to
    // tell which GS base is in use here first (design D3).
    unsafe {
        asm!(
            "mov ds, {z:x}",
            "mov es, {z:x}",
            "mov fs, {z:x}",
            "swapgs",
            "mov gs, {z:x}",
            "swapgs",
            z = in(reg) 0u32,
            options(nostack, preserves_flags)
        );
    }
}

/// Switches CR3 back to the kernel's tables: call before freeing the tables
/// and the tag of the cell (`root`, `tag`).
pub fn release_user(_root: u64, _tag: u16) {
    // The tag's translations are dropped when its next cell first loads it
    // on each CPU (`enter_user` with `flush`): one CR3 load here, not two
    // (under nested virtualization each load can cost a VM exit).
    leave_user();
}

/// Switches this CPU's CR3 back to the kernel's tables, keeping the cell's
/// translations (another CPU may run it next, or free it; design D4 of
/// `add-smp-scheduling`).
pub fn leave_user() {
    if kpti() {
        return; // the kernel's tables are loaded already
    }
    let pcid = PCID.load(Ordering::Relaxed);
    let kernel = crate::memory::kernel_tables().root();
    USER_CR3[index()].store(kernel, Ordering::Relaxed);
    load_cr3(if pcid { kernel | NO_FLUSH } else { kernel });
}

/// Drops the translations of a cell that keeps running (its permissions
/// shrank, as after a fork); the next entry reloads its tables.
pub fn flush_user(root: u64, tag: u16) {
    let pcid = PCID.load(Ordering::Relaxed);
    // With KPTI the cell's tables cannot be loaded in the kernel (they map
    // no kernel code): the caller marks it stale everywhere
    // ([`stale_everywhere`]) and its next entry flushes its PCID.
    if pcid && tag != 0 && !kpti() && !protected() {
        load_cr3(root | tag as u64); // without bit 63: flushes this PCID
    }
    release_user(root, tag);
    if tag != 0 && !kpti() {
        drop_all();
    }
}

/// Whether a TLB flush done in the kernel leaves every CPU, this one
/// included, with stale translations of the cell: yes with KPTI, where the
/// kernel runs on its own PCID and `INVLPG` cannot reach the cell's.
pub fn stale_everywhere() -> bool {
    kpti()
}

// ---------------------------------------------------------------------------
// KPTI (design D1-D3 of `add-kpti`)
// ---------------------------------------------------------------------------

/// What entering a cell takes on these CPUs: [`KPTI`] and [`CLEARING`]. One
/// word, so that a CPU that needs neither pays for one test.
static NEEDS: AtomicU8 = AtomicU8::new(0);
/// Cells' tables carry only the entry pages of the kernel half.
const KPTI: u8 = 1 << 0;
/// The CPU's buffers are cleared before every return to a cell and before
/// a halt (change `contain-speculation`, design D5).
const CLEARING: u8 = 1 << 1;
/// The kernel half of cells' tables with KPTI ([`init_kpti`]).
static ENTRY_ROOT: AtomicU64 = AtomicU64::new(0);
const IA32_ARCH_CAPABILITIES: u32 = 0x10a;

/// Whether this CPU needs KPTI against Meltdown (rogue data cache load):
/// not on AMD or Hygon CPUs, which are not affected, nor on Intel CPUs
/// that say so (`IA32_ARCH_CAPABILITIES.RDCL_NO`); yes otherwise, as Linux
/// decides.
pub fn kpti_needed() -> bool {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    if amd_like() {
        return false;
    }
    if __cpuid(0).eax >= 7 && __cpuid_count(7, 0).edx & (1 << 29) != 0 {
        // SAFETY: CPUID.7.0:EDX[29] says the MSR exists.
        let caps = unsafe { super::cpu::rdmsr(IA32_ARCH_CAPABILITIES) };
        return caps & 1 == 0;
    }
    true
}

/// Whether the CPU's vendor is AMD or Hygon.
pub(super) fn amd_like() -> bool {
    let vendor = core::arch::x86_64::__cpuid(0);
    let name = [vendor.ebx, vendor.edx, vendor.ecx];
    // "AuthenticAMD", "HygonGenuine"
    name == [0x6874_7541, 0x6974_6e65, 0x444d_4163]
        || name == [0x6f67_7948, 0x6e65_476e, 0x656e_6975]
}

/// Turns one of the bits of [`NEEDS`] on or off.
fn need(bit: u8, on: bool) {
    if on {
        NEEDS.fetch_or(bit, Ordering::Relaxed);
    } else {
        NEEDS.fetch_and(!bit, Ordering::Relaxed);
    }
}

/// Clears the CPU's buffers from now on, before every return to a cell and
/// before a halt, or stops.
pub fn set_clearing(on: bool) {
    need(CLEARING, on);
}

/// Clears this CPU's buffers if [`set_clearing`] says so: before a halt,
/// where the core's other thread takes over what this one used.
#[inline(always)]
pub(super) fn clear_before_halt() {
    if NEEDS.load(Ordering::Relaxed) & CLEARING != 0 {
        super::cpu::clear_buffers();
    }
}

/// How many times each CPU ran a cell until a system call, until an
/// interrupt and until a fault.
#[cfg(feature = "ktest")]
pub(super) static ENTERED: [[AtomicU64; 3]; MAX_CPUS] =
    [const { [const { AtomicU64::new(0) }; 3] }; MAX_CPUS];

/// Whether KPTI is on.
pub fn kpti() -> bool {
    NEEDS.load(Ordering::Relaxed) & KPTI != 0
}

/// Builds the kernel half cells' tables carry with KPTI: the entry code,
/// per-CPU data, GDTs, TSSs, IDT and trap stacks of the `cpus` CPUs online,
/// at their kernel addresses, supervisor only; nothing else of the kernel.
/// Call once, after the other CPUs started.
pub fn init_kpti(cpus: usize) {
    use rhizo_mm::paging::{PageFlags, PageSize, PageTable};
    let mut alloc = || crate::memory::with_frames(|f| f.alloc()).flatten();
    let pt = PageTable::<super::platform::Format>::new(&mut crate::memory::DirectMap, &mut alloc)
        .expect("a frame for the entry tables");
    let mut ranges: alloc::vec::Vec<_> = super::cpu::entry_ranges().into();
    for cpu in 1..cpus {
        let stacks = crate::smp::stacks(cpu);
        for top in [stacks.exception, stacks.double_fault] {
            ranges.push((top - 16 * 1024, top, false));
        }
    }
    for (start, end, code) in ranges {
        let flags = if code {
            PageFlags::empty()
        } else {
            PageFlags::WRITABLE | PageFlags::NO_EXECUTE
        };
        for virt in (start & !0xfff..end).step_by(4096) {
            let phys = crate::memory::translate(virt)
                .expect("entry page is mapped")
                .phys;
            pt.map(
                &mut crate::memory::DirectMap,
                &mut alloc,
                virt,
                phys & !0xfff,
                PageSize::Small,
                flags,
            )
            .expect("entry page mapped once");
        }
    }
    ENTRY_ROOT.store(pt.root(), Ordering::Relaxed);
}

/// Turns KPTI on or off for the cells created from now on: none may be
/// live. With it, every CPU's entry code loads the kernel's tables first.
pub fn set_kpti(on: bool) {
    leave_user();
    need(KPTI, on);
    let root = crate::memory::kernel_tables().root();
    let kernel = match (on, PCID.load(Ordering::Relaxed)) {
        (false, _) => 0,
        (true, true) => root | NO_FLUSH,
        (true, false) => root,
    };
    for (percpu, user) in super::cpu::PERCPU.0.iter().zip(&USER_CR3) {
        percpu.set_kernel_cr3(kernel);
        percpu.set_user_cr3(0);
        user.store(root, Ordering::Relaxed); // every CPU is on the kernel's
    }
}

/// The kernel half a new cell's root carries: all of it, or with KPTI only
/// the entry pages.
pub fn cell_kernel_half() -> rhizo_mm::paging::PageTable<super::platform::Format> {
    match ENTRY_ROOT.load(Ordering::Relaxed) {
        root if kpti() && root != 0 => rhizo_mm::paging::PageTable::from_root(root),
        _ => crate::memory::kernel_tables(),
    }
}

/// Nothing to do on x86_64: instruction fetch sees data writes.
pub fn sync_code(_virt: u64, _len: u64) {}

/// Loads the tables rooted at `root` (sharing the kernel half), untagged:
/// for the self-checks that touch a user page from the kernel.
#[cfg(feature = "ktest")]
pub fn load_tables(root: u64) {
    USER_CR3[index()].store(root, Ordering::Relaxed);
    load_cr3(root);
}

/// The boot CPU's features ([`cpu_features`]), read once by [`init_tags`]:
/// `CPUID` exits to the hypervisor, and snapshots read them each time.
static FEATURES: [AtomicU32; rhizo_cell::cpu::WORDS] =
    [const { AtomicU32::new(0) }; rhizo_cell::cpu::WORDS];
/// Whether the CPU can fault on `CPUID` ([`can_hide`]).
static CPUID_FAULTS: AtomicBool = AtomicBool::new(false);
/// Whether `CPUID` faults on each CPU now ([`cpu_view`]).
static CPUID_FAULTING: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];

fn init_cpu_features() {
    use core::arch::x86_64::__cpuid_count;
    let words = Features::of_cpuid(|leaf, sub| {
        let r = __cpuid_count(leaf, sub);
        [r.eax, r.ebx, r.ecx, r.edx]
    });
    for (slot, word) in FEATURES.iter().zip(words.0) {
        slot.store(word, Ordering::Relaxed);
    }
    // SAFETY: KVM gives every guest `MSR_PLATFORM_INFO`, and QEMU's
    // emulation implements it (reading 0): the only places the kernel runs
    // (design D3 of `add-cpu-profile`). Reading it changes nothing.
    let info = unsafe { super::cpu::rdmsr(PLATFORM_INFO) };
    CPUID_FAULTS.store(info & (1 << 31) != 0, Ordering::Relaxed);
}

/// The instruction-set features of this host's CPU (change
/// `add-cpu-profile`), as `rhizo_cell::cpu` lays them out.
pub fn cpu_features() -> Features {
    Features(core::array::from_fn(|i| {
        FEATURES[i].load(Ordering::Relaxed)
    }))
}

/// Whether the kernel can hide features from cells: only where the CPU
/// faults on `CPUID` (KVM, not QEMU's emulation).
pub fn can_hide() -> bool {
    CPUID_FAULTS.load(Ordering::Relaxed)
}

/// Makes `CPUID` fault on this CPU for the cell about to run if it
/// hides features (`hide`), writing the MSR only when that changes:
/// one compare of the cell's byte otherwise (the `cell.switch` path).
/// Faulting stays on after such a cell; a later cell's first `CPUID`
/// turns it off ([`UserFault::emulate`]). `hide` is only ever true where
/// [`can_hide`] holds: the kernel refuses such cells elsewhere.
#[inline(always)]
pub fn cpu_view(hide: impl FnOnce() -> bool) {
    if hide() {
        set_cpuid_faulting(true);
    }
}

#[inline(never)]
fn set_cpuid_faulting(hide: bool) {
    debug_assert!(!hide || can_hide(), "CPUID faulting without the CPU's");
    if CPUID_FAULTING[index()].swap(hide, Ordering::Relaxed) == hide {
        return;
    }
    // SAFETY: the CPU has CPUID faulting (`can_hide`) when `hide` is set,
    // and clearing bit 0 is what the MSR holds from reset otherwise; the
    // bit changes only what `CPUID` does at CPL 3.
    unsafe { wrmsr(MISC_FEATURES_ENABLES, hide as u64) };
}

/// What each CPU may still hold of each cell, kept apart from the marks the
/// cell host keeps, and checked against them.
#[cfg(feature = "ktest")]
pub mod owed {
    use super::*;

    const CPUS: usize = 4;
    const TAGS: usize = 4096;
    const IDS: usize = 1 << 16;
    /// The root in each CPU's CR3.
    pub static NOW: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
    /// The cell each CPU works on, and its marks: `clean`, and in bit 32
    /// whether it runs as a gang.
    static WORKS: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];
    static MARKS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
    /// Times each cell's translations shrank, by identifier (never reused).
    static SHRANK: [AtomicU32; IDS] = [const { AtomicU32::new(0) }; IDS];
    /// Per CPU and tag: the last cell that dropped it there, and how often
    /// that cell had shrunk then.
    static HELD: [[AtomicU64; TAGS]; CPUS] = [const { [const { AtomicU64::new(0) }; TAGS] }; CPUS];
    /// Unflushed entries checked.
    pub static CHECKED: AtomicU64 = AtomicU64::new(0);

    fn state(id: u32) -> u64 {
        (id as u64) << 32 | SHRANK[id as usize % IDS].load(Ordering::SeqCst) as u64
    }

    /// Where cell `id` is noted: by its tag, or, so that the marks are
    /// checked without tags too, by its identifier.
    fn slot(id: u32, tag: u16) -> usize {
        match tag {
            0 => id as usize % TAGS,
            t => t as usize % TAGS,
        }
    }

    /// This CPU works on cell `id` from now on.
    pub fn works_on(id: u32) {
        WORKS[index()].store(id, Ordering::Relaxed);
    }

    /// The marks this CPU is about to enter with.
    pub fn marks(clean: u32, gang: bool) {
        MARKS[index()].store(clean as u64 | (gang as u64) << 32, Ordering::Relaxed);
    }

    /// This CPU enters the cell it works on, tagged `tag`.
    pub fn entering(cpu: usize, tag: u16, flush: bool) {
        let id = WORKS[cpu].load(Ordering::Relaxed);
        if id == 0 {
            return;
        }
        let (now, held) = (state(id), &HELD[cpu][slot(id, tag)]);
        if flush {
            held.store(now, Ordering::SeqCst);
            return;
        }
        CHECKED.fetch_add(1, Ordering::Relaxed);
        let was = held.load(Ordering::SeqCst);
        let marks = MARKS[cpu].load(Ordering::Relaxed);
        assert!(
            was == now,
            "OWED cpu {cpu} tag {tag} gang {} kpti {} clean {:#x}: enters cell {id} (shrank {}) unflushed, last dropped for cell {} (shrank {})",
            marks >> 32,
            kpti(),
            marks as u32,
            now as u32,
            was >> 32,
            was as u32
        );
    }

    /// The translations of cell `id` shrank; `here`: this CPU dropped the
    /// whole tag.
    pub fn shrank(id: u32, tag: u16, here: bool) {
        SHRANK[id as usize % IDS].fetch_add(1, Ordering::SeqCst);
        if here && !kpti() {
            HELD[index()][slot(id, tag)].store(state(id), Ordering::SeqCst);
        }
    }

    /// The cell this CPU works on lost translations, which this CPU dropped
    /// one by one: it owes nothing more if it owed nothing.
    pub fn shrank_mine() {
        let (cpu, id) = (index(), WORKS[index()].load(Ordering::Relaxed));
        if id == 0 {
            return;
        }
        let before = state(id);
        SHRANK[id as usize % IDS].fetch_add(1, Ordering::SeqCst);
        if kpti() {
            return;
        }
        let tag = NOW_TAG[cpu].load(Ordering::Relaxed) as u16;
        let _ = HELD[cpu][slot(id, tag)].compare_exchange(
            before,
            state(id),
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }
    /// The tag of the cell each CPU works on.
    static NOW_TAG: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];
    /// Notes the tag of [`works_on`]'s cell.
    pub fn tagged(tag: u16) {
        NOW_TAG[index()].store(tag as u32, Ordering::Relaxed);
    }

    /// The tables under `root` are about to be freed.
    pub fn unloaded(root: u64, what: &str) {
        for (cpu, now) in NOW.iter().enumerate() {
            assert!(
                now.load(Ordering::SeqCst) != root,
                "LOADED cpu {cpu} still has {root:#x} kpti {}: {what}",
                kpti()
            );
        }
    }
}
