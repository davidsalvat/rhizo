//! Signal frames and `rt_sigreturn` (change `add-signals`, design D5), as
//! pure functions over the cell's memory, given as two closures.
//!
//! The frames have the layout of Linux's `struct rt_sigframe` on each
//! architecture, because programs read them (unwinders, `faulthandler`,
//! libc's restorers). The offsets are written out here and checked against
//! Linux's uapi headers in the tests.

use super::{SA_ONSTACK, SA_RESTORER};
use crate::Arch;
use alloc::vec;
use rhizo_cell::signals::{
    AltStack, Info, SIGBUS, SIGFPE, SIGILL, SIGSEGV, SIGTRAP, SS_DISABLE, UNBLOCKABLE, realtime,
};
use rhizo_cell::{FpState, Registers, USER_END, elf};

/// The memory of the cell, as the kernel reaches it through its pager.
pub trait UserMemory {
    /// Copies `data` to `addr`; `Err` if any byte cannot be written.
    fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), BadFrame>;
    /// Copies `out.len()` bytes from `addr`; `Err` if any cannot be read.
    fn read(&mut self, addr: u64, out: &mut [u8]) -> Result<(), BadFrame>;
}

/// What delivering one signal to a handler needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delivery {
    pub sig: u8,
    pub info: Info,
    /// The handler's address, `sa_flags` and restorer (0: none).
    pub handler: u64,
    pub flags: u64,
    pub restorer: u64,
    /// The thread's mask before the handler: what `rt_sigreturn` puts back.
    pub mask: u64,
    /// The thread's alternate stack.
    pub stack: AltStack,
    /// Where an AArch64 handler without a restorer returns (the return
    /// page at [`USER_END`]).
    pub return_page: u64,
    /// The syndrome of the fault an AArch64 fault signal comes from.
    pub esr: Option<u64>,
}

/// What `rt_sigreturn` puts back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restored {
    pub regs: Registers,
    /// The thread's mask, never blocking `SIGKILL` or `SIGSTOP`.
    pub mask: u64,
    /// The alternate stack the frame names (applied when valid).
    pub stack: AltStack,
}

/// Why a frame could not be written or read: the cell gets `SIGSEGV`
/// with its default action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadFrame;

/// `ss_flags`: the thread runs on its alternate stack.
const SS_ONSTACK: u32 = 1;

fn put(buf: &mut [u8], at: usize, bytes: &[u8]) {
    buf[at..at + bytes.len()].copy_from_slice(bytes);
}

fn word(buf: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(buf[at..at + 8].try_into().unwrap_or_default())
}

fn half(buf: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(buf[at..at + 4].try_into().unwrap_or_default())
}

/// `siginfo_t`, 128 bytes: `si_signo`, `si_errno`, `si_code`, then from
/// byte 16 `si_addr` for a fault, or `si_pid`, `si_uid` (and `si_value`
/// at 24 for a real-time signal).
pub(crate) fn siginfo(buf: &mut [u8], at: usize, sig: u8, info: &Info) {
    put(buf, at, &i32::from(sig).to_le_bytes());
    put(buf, at + 8, &info.code.to_le_bytes());
    let fault = matches!(sig, SIGSEGV | SIGBUS | SIGILL | SIGFPE | SIGTRAP) && info.code > 0;
    if fault {
        put(buf, at + 16, &info.addr.to_le_bytes());
    } else {
        put(buf, at + 16, &info.pid.to_le_bytes());
        if realtime(sig) {
            put(buf, at + 24, &info.addr.to_le_bytes());
        }
    }
}

/// `stack_t`, 24 bytes, as `uc_stack` saves it.
fn stack_t(buf: &mut [u8], at: usize, stack: &AltStack, on: bool) {
    let flags = if on { SS_ONSTACK } else { stack.flags };
    put(buf, at, &stack.sp.to_le_bytes());
    put(buf, at + 8, &flags.to_le_bytes());
    put(buf, at + 16, &stack.size.to_le_bytes());
}

fn read_stack(buf: &[u8], at: usize) -> AltStack {
    AltStack {
        sp: word(buf, at),
        flags: half(buf, at + 8),
        size: word(buf, at + 16),
    }
}

/// Whether `sp` is on `stack`.
fn on_stack(stack: &AltStack, sp: u64) -> bool {
    stack.flags & SS_DISABLE == 0 && sp.wrapping_sub(stack.sp) < stack.size
}

/// The stack the frame goes below: the alternate stack's top for an
/// `SA_ONSTACK` handler not already on it, else `sp` (less `skip`, the
/// red zone).
fn base(d: &Delivery, sp: u64, skip: u64) -> (u64, bool) {
    let on = on_stack(&d.stack, sp);
    if d.flags & SA_ONSTACK != 0 && d.stack.flags & SS_DISABLE == 0 && !on {
        (d.stack.sp.wrapping_add(d.stack.size), true)
    } else {
        (sp.wrapping_sub(skip), on)
    }
}

/// Writes the frame of `d` for a thread in `regs` and returns the
/// registers that enter the handler (design D5). The caller has saved the
/// thread's FP/SIMD state into `regs.fp`.
pub fn build(
    arch: Arch,
    regs: &Registers,
    d: &Delivery,
    mem: &mut impl UserMemory,
) -> Result<Registers, BadFrame> {
    match arch {
        Arch::Aarch64 => a64::build(regs, d, mem),
        Arch::X86_64 => x64::build(regs, d, mem),
    }
}

/// Reads the frame of a handler that returned (`rt_sigreturn` in a thread
/// whose registers are `regs`) and checks it: only what a cell may set
/// comes back (spec `isolation`).
pub fn restore(
    arch: Arch,
    regs: &Registers,
    mem: &mut impl UserMemory,
) -> Result<Restored, BadFrame> {
    match arch {
        Arch::Aarch64 => a64::restore(regs, mem),
        Arch::X86_64 => x64::restore(regs, mem),
    }
}

/// AArch64: `struct rt_sigframe { siginfo_t info; struct ucontext uc; }`
/// then a frame record `{x29, x30}`.
pub(crate) mod a64 {
    use super::*;

    /// `uc` in the frame.
    pub const UC: usize = 128;
    /// `uc_stack`, `uc_sigmask`, `uc_mcontext` in `struct ucontext`.
    pub const UC_STACK: usize = 16;
    pub const UC_SIGMASK: usize = 40;
    pub const UC_MCONTEXT: usize = 176;
    /// In `struct sigcontext`: `fault_address`, `regs[31]`, `sp`, `pc`,
    /// `pstate`, `__reserved[4096]`.
    pub const SC_FAULT: usize = 0;
    pub const SC_REGS: usize = 8;
    pub const SC_SP: usize = 256;
    pub const SC_PC: usize = 264;
    pub const SC_PSTATE: usize = 272;
    pub const SC_RESERVED: usize = 288;
    /// `sizeof(struct rt_sigframe)`.
    pub const SIZE: usize = UC + UC_MCONTEXT + SC_RESERVED + 4096;
    /// `struct fpsimd_context`: header, `fpsr`, `fpcr`, `vregs[32]`.
    pub const FPSIMD_MAGIC: u32 = 0x4650_8001;
    pub const FPSIMD_SIZE: usize = 528;
    pub const ESR_MAGIC: u32 = 0x4553_5201;
    pub const ESR_SIZE: usize = 16;
    /// `PSTATE` bits a cell may set: `NZCV` and `SSBS`.
    pub const PSTATE_USER: u64 = 0xf000_0000 | 1 << 12;
    /// `FPCR` and `FPSR` bits a cell may set.
    pub const FPCR_USER: u64 = 0x07ff_9f07;
    pub const FPSR_USER: u64 = 0xf800_009f;

    const SC: usize = UC + UC_MCONTEXT;

    pub fn build(
        regs: &Registers,
        d: &Delivery,
        mem: &mut impl UserMemory,
    ) -> Result<Registers, BadFrame> {
        let (top, on) = base(d, regs.sp, 0);
        let frame = top.wrapping_sub((SIZE + 16) as u64) & !15;
        if !(4096..USER_END).contains(&frame) {
            return Err(BadFrame);
        }
        let mut buf = vec![0u8; SIZE + 16];
        siginfo(&mut buf, 0, d.sig, &d.info);
        stack_t(&mut buf, UC + UC_STACK, &d.stack, on);
        put(&mut buf, UC + UC_SIGMASK, &d.mask.to_le_bytes());
        put(
            &mut buf,
            SC + SC_FAULT,
            &d.esr.map_or(0, |_| d.info.addr).to_le_bytes(),
        );
        for (i, r) in regs.gpr.iter().enumerate() {
            put(&mut buf, SC + SC_REGS + i * 8, &r.to_le_bytes());
        }
        put(&mut buf, SC + SC_SP, &regs.sp.to_le_bytes());
        put(&mut buf, SC + SC_PC, &regs.pc.to_le_bytes());
        put(&mut buf, SC + SC_PSTATE, &regs.flags.to_le_bytes());
        let mut at = SC + SC_RESERVED;
        put(&mut buf, at, &FPSIMD_MAGIC.to_le_bytes());
        put(&mut buf, at + 4, &(FPSIMD_SIZE as u32).to_le_bytes());
        put(&mut buf, at + 8, &(regs.fp.0[65] as u32).to_le_bytes()); // FPSR
        put(&mut buf, at + 12, &(regs.fp.0[64] as u32).to_le_bytes()); // FPCR
        for (i, w) in regs.fp.0[..64].iter().enumerate() {
            put(&mut buf, at + 16 + i * 8, &w.to_le_bytes());
        }
        at += FPSIMD_SIZE;
        if let Some(esr) = d.esr {
            put(&mut buf, at, &ESR_MAGIC.to_le_bytes());
            put(&mut buf, at + 4, &(ESR_SIZE as u32).to_le_bytes());
            put(&mut buf, at + 8, &esr.to_le_bytes());
        }
        // The terminating null record is already zero; then the frame
        // record.
        put(&mut buf, SIZE, &regs.gpr[29].to_le_bytes());
        put(&mut buf, SIZE + 8, &regs.gpr[30].to_le_bytes());
        mem.write(frame, &buf)?;
        let mut out = *regs;
        out.pc = d.handler;
        out.sp = frame;
        out.gpr[0] = u64::from(d.sig);
        out.gpr[1] = frame;
        out.gpr[2] = frame + UC as u64;
        out.gpr[29] = frame + SIZE as u64;
        out.gpr[30] = if d.flags & SA_RESTORER != 0 {
            d.restorer
        } else {
            d.return_page
        };
        Ok(out)
    }

    pub fn restore(regs: &Registers, mem: &mut impl UserMemory) -> Result<Restored, BadFrame> {
        let frame = regs.sp;
        if frame & 15 != 0 {
            return Err(BadFrame);
        }
        let mut buf = vec![0u8; SIZE];
        mem.read(frame, &mut buf)?;
        let mut out = *regs;
        for (i, r) in out.gpr.iter_mut().enumerate() {
            *r = word(&buf, SC + SC_REGS + i * 8);
        }
        out.sp = word(&buf, SC + SC_SP);
        out.pc = word(&buf, SC + SC_PC);
        out.flags = word(&buf, SC + SC_PSTATE) & PSTATE_USER;
        if out.pc >= USER_END || out.sp > USER_END {
            return Err(BadFrame);
        }
        // The records of `__reserved`: FP/SIMD first, an optional syndrome,
        // then the null record; nothing else.
        let mut at = SC + SC_RESERVED;
        if half(&buf, at) != FPSIMD_MAGIC || half(&buf, at + 4) as usize != FPSIMD_SIZE {
            return Err(BadFrame);
        }
        let fpsr = u64::from(half(&buf, at + 8));
        let fpcr = u64::from(half(&buf, at + 12));
        if fpsr & !FPSR_USER != 0 || fpcr & !FPCR_USER != 0 {
            return Err(BadFrame);
        }
        let mut fp = FpState::default();
        for (i, w) in fp.0[..64].iter_mut().enumerate() {
            *w = word(&buf, at + 16 + i * 8);
        }
        fp.0[64] = fpcr;
        fp.0[65] = fpsr;
        out.fp = fp;
        at += FPSIMD_SIZE;
        if half(&buf, at) == ESR_MAGIC && half(&buf, at + 4) as usize == ESR_SIZE {
            at += ESR_SIZE;
        }
        if word(&buf, at) != 0 {
            return Err(BadFrame);
        }
        Ok(Restored {
            regs: out,
            mask: word(&buf, UC + UC_SIGMASK) & !UNBLOCKABLE,
            stack: read_stack(&buf, UC + UC_STACK),
        })
    }
}

/// x86_64: `struct rt_sigframe { char *pretcode; struct ucontext uc;
/// siginfo_t info; }`, the FXSAVE area 64-byte aligned above it.
pub(crate) mod x64 {
    use super::*;

    /// `uc` and `info` in the frame.
    pub const UC: usize = 8;
    pub const INFO: usize = 312;
    /// `sizeof(struct rt_sigframe)`.
    pub const SIZE: usize = 440;
    /// In `struct ucontext`: `uc_flags`, `uc_stack`, `uc_mcontext`,
    /// `uc_sigmask`.
    pub const UC_FLAGS: usize = 0;
    pub const UC_STACK: usize = 16;
    pub const UC_MCONTEXT: usize = 40;
    pub const UC_SIGMASK: usize = 296;
    /// In `struct sigcontext`: `r8`..`r15`, `rdi`, `rsi`, `rbp`, `rbx`,
    /// `rdx`, `rax`, `rcx`, `rsp`, `rip`, `eflags`, then the selectors
    /// (`cs`, `gs`, `fs`, `ss`), `err`, `trapno`, `oldmask`, `cr2`,
    /// `fpstate`.
    pub const SC_RIP: usize = 128;
    pub const SC_EFLAGS: usize = 136;
    pub const SC_CS: usize = 144;
    pub const SC_SS: usize = 150;
    pub const SC_CR2: usize = 176;
    pub const SC_FPSTATE: usize = 184;
    /// `uc_flags`: `UC_SIGCONTEXT_SS | UC_STRICT_RESTORE_SS`.
    pub const UC_SS_FLAGS: u64 = 2 | 4;
    /// The FXSAVE image.
    pub const FP_SIZE: usize = 512;
    /// Bytes below `rsp` a function may use without moving it.
    pub const RED_ZONE: u64 = 128;
    /// The cell's selectors (`__USER_CS`, `__USER_DS`).
    pub const USER_CS: u16 = 0x33;
    pub const USER_SS: u16 = 0x2b;
    /// `RFLAGS` bits a cell may set (Linux's `FIX_EFLAGS`): `AC`, `OF`,
    /// `DF`, `TF`, `SF`, `ZF`, `AF`, `PF`, `CF`, `RF`.
    pub const FIX_EFLAGS: u64 =
        1 << 18 | 1 << 11 | 1 << 10 | 1 << 8 | 1 << 7 | 1 << 6 | 1 << 4 | 1 << 2 | 1 | 1 << 16;
    /// What enters a handler clears: `DF`, `RF`, `TF`.
    const ENTRY_CLEARS: u64 = 1 << 10 | 1 << 16 | 1 << 8;
    /// `MXCSR` bits that exist (`MXCSR_MASK` of every CPU Rhizo runs on).
    pub const MXCSR_USER: u32 = 0xffff;

    /// `sigcontext` slot of each `gpr` (rax rbx rcx rdx rsi rdi rbp
    /// r8..r15), in words.
    const SLOT: [usize; 15] = [13, 11, 14, 12, 9, 8, 10, 0, 1, 2, 3, 4, 5, 6, 7];
    const SC: usize = UC + UC_MCONTEXT;

    pub fn build(
        regs: &Registers,
        d: &Delivery,
        mem: &mut impl UserMemory,
    ) -> Result<Registers, BadFrame> {
        let (top, on) = base(d, regs.sp, RED_ZONE);
        let fp_at = top.wrapping_sub(FP_SIZE as u64) & !63;
        let frame = (fp_at.wrapping_sub(SIZE as u64) & !15).wrapping_sub(8);
        if fp_at >= USER_END || !(4096..USER_END).contains(&frame) {
            return Err(BadFrame);
        }
        let mut buf = vec![0u8; fp_at as usize - frame as usize + FP_SIZE];
        put(&mut buf, 0, &d.restorer.to_le_bytes());
        put(&mut buf, UC + UC_FLAGS, &UC_SS_FLAGS.to_le_bytes());
        stack_t(&mut buf, UC + UC_STACK, &d.stack, on);
        for (i, &slot) in SLOT.iter().enumerate() {
            put(&mut buf, SC + slot * 8, &regs.gpr[i].to_le_bytes());
        }
        put(&mut buf, SC + 15 * 8, &regs.sp.to_le_bytes());
        put(&mut buf, SC + SC_RIP, &regs.pc.to_le_bytes());
        put(&mut buf, SC + SC_EFLAGS, &regs.flags.to_le_bytes());
        put(&mut buf, SC + SC_CS, &USER_CS.to_le_bytes());
        put(&mut buf, SC + SC_SS, &USER_SS.to_le_bytes());
        put(&mut buf, SC + SC_CR2, &d.info.addr.to_le_bytes());
        put(&mut buf, SC + SC_FPSTATE, &fp_at.to_le_bytes());
        put(&mut buf, UC + UC_SIGMASK, &d.mask.to_le_bytes());
        siginfo(&mut buf, INFO, d.sig, &d.info);
        let fp = (fp_at - frame) as usize;
        for (i, w) in regs.fp.0[..FP_SIZE / 8].iter().enumerate() {
            put(&mut buf, fp + i * 8, &w.to_le_bytes());
        }
        mem.write(frame, &buf)?;
        let mut out = *regs;
        out.pc = d.handler;
        out.sp = frame;
        out.gpr[5] = u64::from(d.sig); // rdi
        out.gpr[4] = frame + INFO as u64; // rsi
        out.gpr[3] = frame + UC as u64; // rdx
        out.gpr[0] = 0; // rax
        out.flags &= !ENTRY_CLEARS;
        out.fp = FpState::initial(elf::Machine::X86_64);
        Ok(out)
    }

    pub fn restore(regs: &Registers, mem: &mut impl UserMemory) -> Result<Restored, BadFrame> {
        // The handler's `ret` popped `pretcode`.
        let frame = regs.sp.wrapping_sub(8);
        let mut buf = vec![0u8; SIZE];
        mem.read(frame, &mut buf)?;
        let mut out = *regs;
        for (i, &slot) in SLOT.iter().enumerate() {
            out.gpr[i] = word(&buf, SC + slot * 8);
        }
        out.sp = word(&buf, SC + 15 * 8);
        out.pc = word(&buf, SC + SC_RIP);
        out.flags = (regs.flags & !FIX_EFLAGS) | (word(&buf, SC + SC_EFLAGS) & FIX_EFLAGS);
        if out.pc >= USER_END || out.sp > USER_END {
            return Err(BadFrame);
        }
        let fp_at = word(&buf, SC + SC_FPSTATE);
        out.fp = if fp_at == 0 {
            FpState::initial(elf::Machine::X86_64)
        } else {
            let mut raw = [0u8; FP_SIZE];
            mem.read(fp_at, &mut raw)?;
            // `MXCSR` with a bit that does not exist would fault the
            // kernel's `FXRSTOR`: refused before it is loaded.
            if half(&raw, 24) & !MXCSR_USER != 0 {
                return Err(BadFrame);
            }
            let mut fp = FpState::default();
            for (i, w) in fp.0[..FP_SIZE / 8].iter_mut().enumerate() {
                *w = word(&raw, i * 8);
            }
            fp
        };
        Ok(Restored {
            regs: out,
            mask: word(&buf, UC + UC_SIGMASK) & !UNBLOCKABLE,
            stack: read_stack(&buf, UC + UC_STACK),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rhizo_cell::signals::{SIGUSR1, bit};
    use std::collections::BTreeMap;

    /// Memory of 4 KiB pages; `writable` pages take writes.
    #[derive(Default)]
    struct Pages {
        bytes: BTreeMap<u64, u8>,
        mapped: std::collections::BTreeSet<u64>,
        readonly: std::collections::BTreeSet<u64>,
    }

    impl Pages {
        fn map(&mut self, from: u64, to: u64) {
            for p in (from & !4095..to).step_by(4096) {
                self.mapped.insert(p);
            }
        }
    }

    impl UserMemory for Pages {
        fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), BadFrame> {
            for i in 0..data.len() as u64 {
                let p = (addr + i) & !4095;
                if !self.mapped.contains(&p) || self.readonly.contains(&p) {
                    return Err(BadFrame);
                }
            }
            for (i, b) in data.iter().enumerate() {
                self.bytes.insert(addr + i as u64, *b);
            }
            Ok(())
        }
        fn read(&mut self, addr: u64, out: &mut [u8]) -> Result<(), BadFrame> {
            for (i, b) in out.iter_mut().enumerate() {
                let a = addr + i as u64;
                if !self.mapped.contains(&(a & !4095)) {
                    return Err(BadFrame);
                }
                *b = self.bytes.get(&a).copied().unwrap_or(0);
            }
            Ok(())
        }
    }

    impl Pages {
        fn u64_at(&mut self, at: u64) -> u64 {
            let mut b = [0; 8];
            self.read(at, &mut b).unwrap();
            u64::from_le_bytes(b)
        }
        fn u32_at(&mut self, at: u64) -> u32 {
            let mut b = [0; 4];
            self.read(at, &mut b).unwrap();
            u32::from_le_bytes(b)
        }
    }

    const STACK: u64 = 0x7000_0000;

    fn stack() -> Pages {
        let mut m = Pages::default();
        m.map(STACK - 0x10000, STACK + 0x1000);
        m
    }

    fn regs(arch: Arch) -> Registers {
        let mut r = Registers {
            pc: 0x40_1234,
            sp: STACK - 0x100,
            ..Registers::default()
        };
        for (i, g) in r.gpr.iter_mut().enumerate() {
            *g = 0x1000 + i as u64;
        }
        if arch == Arch::X86_64 {
            r.gpr[15..].fill(0); // x86_64 has 15
            r.flags = 0x202 | 1; // IF, CF
            r.fp = FpState::initial(elf::Machine::X86_64);
        } else {
            r.flags = 0x6000_0000; // Z, C
        }
        r.fp.0[10] = 0xabcd;
        r
    }

    fn delivery() -> Delivery {
        Delivery {
            sig: SIGUSR1,
            info: Info {
                code: 0,
                pid: 7,
                addr: 0,
            },
            handler: 0x40_2000,
            flags: SA_RESTORER,
            restorer: 0x40_3000,
            mask: bit(SIGUSR1 + 1),
            stack: AltStack {
                sp: 0,
                flags: SS_DISABLE,
                size: 0,
            },
            return_page: USER_END,
            esr: None,
        }
    }

    #[test]
    fn frames_have_linux_layout_on_aarch64() {
        // Linux arm64 uapi: sizeof(struct sigcontext) 4384, of struct
        // ucontext 4560, of struct rt_sigframe 4688.
        assert_eq!(a64::SC_RESERVED + 4096, 4384);
        assert_eq!(a64::UC_MCONTEXT + 4384, 4560);
        assert_eq!(a64::SIZE, 4688);
        let (r, d) = (regs(Arch::Aarch64), delivery());
        let mut m = stack();
        let h = build(Arch::Aarch64, &r, &d, &mut m).unwrap();
        let f = h.sp;
        assert_eq!(f & 15, 0, "16-byte aligned");
        assert_eq!(
            f + a64::SIZE as u64 + 16,
            (STACK - 0x100) & !15,
            "right below sp"
        );
        assert_eq!(
            (h.pc, h.gpr[0], h.gpr[1], h.gpr[2]),
            (0x40_2000, 10, f, f + 128)
        );
        assert_eq!(h.gpr[30], 0x40_3000, "the restorer");
        assert_eq!(h.gpr[29], f + 4688, "the frame record");
        assert_eq!(m.u64_at(f + 4688), r.gpr[29]);
        assert_eq!(m.u64_at(f + 4696), r.gpr[30]);
        assert_eq!(m.u32_at(f), 10, "si_signo");
        assert_eq!(m.u32_at(f + 16), 7, "si_pid");
        assert_eq!(m.u64_at(f + 128 + 40), d.mask, "uc_sigmask");
        assert_eq!(m.u32_at(f + 128 + 24), SS_DISABLE, "uc_stack.ss_flags");
        let sc = f + 128 + 176;
        assert_eq!(m.u64_at(sc + 8 + 3 * 8), r.gpr[3], "regs[3]");
        assert_eq!(m.u64_at(sc + 256), r.sp);
        assert_eq!(m.u64_at(sc + 264), r.pc);
        assert_eq!(m.u64_at(sc + 272), r.flags, "pstate");
        assert_eq!(m.u32_at(sc + 288), 0x4650_8001, "fpsimd_context magic");
        assert_eq!(m.u32_at(sc + 292), 528);
        assert_eq!(m.u64_at(sc + 288 + 16 + 80), 0xabcd, "v5's low half");
        assert_eq!(m.u64_at(sc + 288 + 528), 0, "the null record");
        // Without a restorer: the return page.
        let h = build(Arch::Aarch64, &r, &Delivery { flags: 0, ..d }, &mut m).unwrap();
        assert_eq!(h.gpr[30], USER_END);
    }

    #[test]
    fn frames_have_linux_layout_on_x86_64() {
        // Linux x86 uapi: sizeof(struct sigcontext) 256, of struct
        // ucontext 304, of struct rt_sigframe 440.
        assert_eq!(x64::UC_SIGMASK + 8, 304);
        assert_eq!(x64::INFO, 8 + 304);
        assert_eq!(x64::SIZE, 440);
        let (r, d) = (regs(Arch::X86_64), delivery());
        let mut m = stack();
        let h = build(Arch::X86_64, &r, &d, &mut m).unwrap();
        let f = h.sp;
        assert_eq!((f + 8) & 15, 0, "rsp + 8 16-byte aligned at entry");
        assert!(f + 440 <= STACK - 0x100 - 128, "below the red zone");
        assert_eq!(m.u64_at(f), 0x40_3000, "pretcode");
        assert_eq!(
            (h.gpr[5], h.gpr[4], h.gpr[3], h.gpr[0]),
            (10, f + 312, f + 8, 0)
        );
        assert_eq!(
            h.fp,
            FpState::initial(elf::Machine::X86_64),
            "FP state reset"
        );
        let sc = f + 8 + 40;
        assert_eq!(m.u64_at(sc), r.gpr[7], "r8");
        assert_eq!(m.u64_at(sc + 13 * 8), r.gpr[0], "rax");
        assert_eq!(m.u64_at(sc + 15 * 8), r.sp, "rsp");
        assert_eq!(m.u64_at(sc + 128), r.pc, "rip");
        assert_eq!(m.u64_at(sc + 136), r.flags, "eflags");
        let fp = m.u64_at(sc + 184);
        assert_eq!(fp & 63, 0, "fpstate 64-byte aligned");
        assert!(fp >= f + 440, "above the frame");
        assert_eq!(m.u32_at(fp + 24), 0x1f80, "MXCSR");
        assert_eq!(m.u64_at(fp + 80), 0xabcd);
        assert_eq!(m.u64_at(f + 8 + 296), d.mask, "uc_sigmask");
        assert_eq!(m.u32_at(f + 312 + 16), 7, "si_pid");
    }

    #[test]
    fn frames_fault_information() {
        let mut d = delivery();
        d.sig = SIGSEGV;
        d.info = Info {
            code: 1, // SEGV_MAPERR
            pid: 0,
            addr: 0xdead_0000,
        };
        d.esr = Some(0x9200_0046);
        let mut m = stack();
        let h = build(Arch::Aarch64, &regs(Arch::Aarch64), &d, &mut m).unwrap();
        assert_eq!(m.u64_at(h.sp + 16), 0xdead_0000, "si_addr");
        let sc = h.sp + 128 + 176;
        assert_eq!(m.u64_at(sc), 0xdead_0000, "fault_address");
        assert_eq!(m.u32_at(sc + 288 + 528), 0x4553_5201, "esr_context");
        assert_eq!(m.u64_at(sc + 288 + 528 + 8), 0x9200_0046);
        // The frame reads back with its syndrome record.
        let back = restore(Arch::Aarch64, &h, &mut m).unwrap();
        assert_eq!(back.regs.pc, regs(Arch::Aarch64).pc);
    }

    #[test]
    fn frames_go_on_the_alternate_stack() {
        for arch in [Arch::Aarch64, Arch::X86_64] {
            let mut d = delivery();
            d.flags |= SA_ONSTACK;
            d.stack = AltStack {
                sp: 0x5000_0000,
                flags: 0,
                size: 0x4000,
            };
            let mut m = stack();
            m.map(0x5000_0000, 0x5000_4000);
            let h = build(arch, &regs(arch), &d, &mut m).unwrap();
            assert!((0x5000_0000..0x5000_4000).contains(&h.sp), "{arch:?}");
            // Already on it: the frame goes below the current sp.
            let mut on = regs(arch);
            on.sp = 0x5000_3000;
            let h = build(arch, &on, &d, &mut m).unwrap();
            assert!(h.sp < 0x5000_3000 && h.sp > 0x5000_0000, "{arch:?}");
            // Unmapped or read-only: refused.
            let mut m = stack();
            assert_eq!(build(arch, &regs(arch), &d, &mut m), Err(BadFrame));
            m.map(0x5000_0000, 0x5000_4000);
            m.readonly.insert(0x5000_3000);
            assert_eq!(build(arch, &regs(arch), &d, &mut m), Err(BadFrame));
        }
    }

    #[test]
    fn frames_refused_on_a_stack_nowhere() {
        for arch in [Arch::Aarch64, Arch::X86_64] {
            let d = delivery();
            for sp in [0, 0x100, 0xffff_8000_0000_1000, USER_END + 0x10000] {
                let mut r = regs(arch);
                r.sp = sp;
                let mut m = stack();
                assert_eq!(
                    build(arch, &r, &d, &mut m),
                    Err(BadFrame),
                    "{arch:?} {sp:#x}"
                );
            }
        }
    }

    /// Builds a frame, lets `edit` change it in memory, then restores.
    fn edited(arch: Arch, edit: impl FnOnce(&mut Pages, u64)) -> Result<Restored, BadFrame> {
        let r = regs(arch);
        let mut m = stack();
        let h = build(arch, &r, &delivery(), &mut m).unwrap();
        edit(&mut m, h.sp);
        let mut at_return = h;
        if arch == Arch::X86_64 {
            at_return.sp += 8; // `ret` popped `pretcode`
        }
        restore(arch, &at_return, &mut m)
    }

    fn set(m: &mut Pages, at: u64, v: u64) {
        m.write(at, &v.to_le_bytes()).unwrap();
    }

    /// Every bit of the saved `PSTATE`, one at a time: only those a cell
    /// may set (`NZCV`, `SSBS`) are loaded, the others are left out and
    /// the frame still loads. A cell at EL0 can read few of them back, so
    /// this is where each one is checked.
    #[test]
    fn frames_load_only_the_pstate_bits_of_a_cell() {
        let sc = 128 + 176;
        for bit in 0..64 {
            let r = edited(Arch::Aarch64, |m, f| set(m, f + sc as u64 + 272, 1 << bit));
            let flags = r.unwrap_or_else(|e| panic!("bit {bit}: {e:?}")).regs.flags;
            assert_eq!(flags, (1 << bit) & a64::PSTATE_USER, "bit {bit}");
        }
    }

    #[test]
    fn frames_each_refused_field_aarch64() {
        let sc = 128 + 176;
        let bad: [(&str, usize, u64); 6] = [
            ("pc in the kernel half", sc + 264, 0xffff_0000_0000_1000),
            ("sp in the kernel half", sc + 256, 0xffff_8000_0000_0000),
            ("FP magic", sc + 288, 0x1234),
            ("FP size", sc + 288, 999 << 32 | 0x4650_8001),
            ("FPCR bits", sc + 288 + 8, 0x8000_0000 << 32),
            ("an unknown record", sc + 288 + 528, 0x99),
        ];
        for (what, at, v) in bad {
            let r = edited(Arch::Aarch64, |m, f| set(m, f + at as u64, v));
            assert_eq!(r, Err(BadFrame), "{what}");
        }
        // Privileged PSTATE bits are dropped, not loaded: EL1h, DAIF.
        let r = edited(Arch::Aarch64, |m, f| {
            set(m, f + sc as u64 + 272, 0x3c5 | 0x6000_0000)
        });
        assert_eq!(r.unwrap().regs.flags, 0x6000_0000);
        // A misaligned or unmapped frame.
        let mut m = stack();
        let mut r = regs(Arch::Aarch64);
        r.sp = STACK - 0x101;
        assert_eq!(restore(Arch::Aarch64, &r, &mut m), Err(BadFrame));
        r.sp = 0x1000;
        assert_eq!(restore(Arch::Aarch64, &r, &mut m), Err(BadFrame));
    }

    #[test]
    fn frames_each_refused_field_x86_64() {
        let sc = 8 + 40;
        let r = edited(Arch::X86_64, |m, f| {
            set(m, f + sc as u64 + 128, 0xffff_8000_0000_0000)
        });
        assert_eq!(r, Err(BadFrame), "rip in the kernel half");
        let r = edited(Arch::X86_64, |m, f| {
            set(m, f + sc as u64 + 128, 0x8000_0000_0000)
        });
        assert_eq!(r, Err(BadFrame), "rip not canonical");
        let r = edited(Arch::X86_64, |m, f| {
            set(m, f + sc as u64 + 120, 0xffff_ffff_ffff_f000)
        });
        assert_eq!(r, Err(BadFrame), "rsp in the kernel half");
        let r = edited(Arch::X86_64, |m, f| {
            let fp = m.u64_at(f + sc as u64 + 184);
            m.write(fp + 24, &0x1_0000u32.to_le_bytes()).unwrap();
        });
        assert_eq!(r, Err(BadFrame), "MXCSR reserved bit");
        let r = edited(Arch::X86_64, |m, f| set(m, f + sc as u64 + 184, 0x8));
        assert_eq!(r, Err(BadFrame), "FP area unmapped");
        // IOPL, IF cleared, NT, VM: not loaded; the cell's own flags kept.
        let r = edited(Arch::X86_64, |m, f| {
            set(m, f + sc as u64 + 136, 0x3000 | 0x4000 | 0x2_0000 | 1 << 18)
        });
        let flags = r.unwrap().regs.flags;
        assert_eq!(flags & 0x3000, 0, "IOPL");
        assert_eq!(flags & 0x200, 0x200, "IF stays");
        assert_eq!(flags & (0x4000 | 0x2_0000), 0, "NT, VM");
        assert_eq!(flags & 1 << 18, 1 << 18, "AC may be set");
        // Selectors in the frame are never loaded.
        let r = edited(Arch::X86_64, |m, f| {
            set(m, f + sc as u64 + 144, 0x0008_0010)
        });
        assert!(r.is_ok());
        // No FP area: the initial state.
        let r = edited(Arch::X86_64, |m, f| set(m, f + sc as u64 + 184, 0));
        assert_eq!(r.unwrap().regs.fp, FpState::initial(elf::Machine::X86_64));
    }

    #[test]
    fn frames_mask_and_stack_come_back() {
        for arch in [Arch::Aarch64, Arch::X86_64] {
            let mask = if arch == Arch::Aarch64 {
                128 + 40
            } else {
                8 + 296
            };
            let r = edited(arch, |m, f| set(m, f + mask, u64::MAX)).unwrap();
            assert_eq!(
                r.mask, !UNBLOCKABLE,
                "{arch:?}: SIGKILL, SIGSTOP never blocked"
            );
            assert_eq!(r.stack.flags, SS_DISABLE);
        }
    }

    fn any_regs(arch: Arch) -> impl Strategy<Value = Registers> {
        (
            0u64..USER_END,
            0x10_0000u64..0x7000_0000,
            prop::array::uniform31(any::<u64>()),
            any::<u64>(),
            prop::array::uniform32(any::<u64>()),
            any::<u64>(),
        )
            .prop_map(move |(pc, sp_off, mut gpr, flags, v, fpctl)| {
                let mut r = Registers {
                    pc,
                    sp: STACK - (sp_off % 0x8000),
                    ..Registers::default()
                };
                let mut fp = FpState::default();
                fp.0[..32].copy_from_slice(&v);
                if arch == Arch::X86_64 {
                    gpr[15..].fill(0);
                    r.flags = 0x202 | (flags & x64::FIX_EFLAGS);
                    fp.0[3] = (fp.0[3] & !0xffff_ffff) | (fpctl & u64::from(x64::MXCSR_USER));
                    fp.0[64..].fill(0);
                } else {
                    r.flags = flags & a64::PSTATE_USER;
                    fp.0[32..64].copy_from_slice(&v);
                    fp.0[64] = fpctl & a64::FPCR_USER;
                    fp.0[65] = (fpctl >> 32) & a64::FPSR_USER;
                }
                r.gpr = gpr;
                r.fp = fp;
                r
            })
    }

    fn round_trip(arch: Arch, r: Registers, mask: u64) -> Result<(), TestCaseError> {
        let mut m = stack();
        let d = Delivery { mask, ..delivery() };
        let h = build(arch, &r, &d, &mut m).unwrap();
        let mut at_return = h;
        if arch == Arch::X86_64 {
            at_return.sp += 8;
        }
        let back = restore(arch, &at_return, &mut m).unwrap();
        prop_assert_eq!(back.regs, r);
        prop_assert_eq!(back.mask, mask & !UNBLOCKABLE);
        Ok(())
    }

    proptest! {
        #[test]
        fn frame_round_trip(r in any_regs(Arch::Aarch64), x in any_regs(Arch::X86_64), mask: u64) {
            round_trip(Arch::Aarch64, r, mask)?;
            round_trip(Arch::X86_64, x, mask)?;
        }
    }
}
