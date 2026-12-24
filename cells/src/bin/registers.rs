//! The registers cell code can write that the kernel does not save per
//! thread (change `reset-user-registers`): x86_64's segment selectors, and
//! on both architectures what a cell finds where its thread pointer is.
//!
//! - no argument, or `look N`: only reads them, `N` times (default 100)
//!   with a yield between; they must be as a program starts with them.
//!   Prints `registers clean`;
//! - `fill N`: writes all of them and yields, `N` times;
//! - `closed K`: does `K` of [`closed`], which must end the cell;
//! - `load S` (x86_64): loads selector `S` in FS over a thread pointer of
//!   8, and in GS, and prints where each segment then starts; or the cell
//!   ends, where it may not load `S`;
//! - `pending N` (x86_64): leaves an x87 error pending over `N` yields and
//!   then meets it, which must end the cell; `x87 N`: uses the x87 over `N`
//!   yields and prints `x87 ok`;
//! - `table fs` or `table gs` (x86_64): writes a segment descriptor in its
//!   own memory and loads it, which must end the cell;
//! - `copies N`: sets its thread pointer, prints `ready` and sleeps 20 ms
//!   (where a host freezes it), then prints `copy` and sleeps 20 ms again
//!   (where a host forks the copy). The copy that was forked then changes
//!   its thread pointer without a system call, `N` times (with a third
//!   argument, in the way that leaves nothing to see in a selector); its
//!   fork, with the same thread pointer, must keep it, and prints
//!   `pointer kept`.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, nr, number, print, sleep_ns, syscall, yield_now};

/// Where the thread pointer of `copies` points.
static BLOCK: u64 = 0x5afe_c0de;

#[cfg(target_arch = "x86_64")]
mod registers {
    use core::arch::asm;

    /// The user data selector: a segment at 0, on Linux too.
    const DATA: u16 = 0x2b;

    pub fn fill() {
        // SAFETY: in 64-bit mode only the bases of FS and GS matter, and
        // this program uses neither.
        unsafe {
            asm!("mov ds, {s:x}", "mov es, {s:x}", "mov fs, {s:x}", "mov gs, {s:x}",
                 s = in(reg) DATA as u32, options(nostack));
        }
    }

    pub fn clean() -> bool {
        static WORD: u64 = 0x1234_5678_9abc;
        let (ds, es, fs, gs): (u32, u32, u32, u32);
        let (word, at_pointer): (u64, u64);
        // SAFETY: reads the selectors, and `WORD` through GS and FS, whose
        // bases must be 0 (this program set no thread pointer).
        unsafe {
            asm!("mov {:e}, ds", "mov {:e}, es", "mov {:e}, fs", "mov {:e}, gs",
                 out(reg) ds, out(reg) es, out(reg) fs, out(reg) gs,
                 options(nostack, readonly));
            asm!("mov {}, gs:[{at}]", "mov {}, fs:[{at}]", out(reg) word,
                 out(reg) at_pointer, at = in(reg) &WORD, options(nostack, readonly));
        }
        (ds | es | fs | gs) == 0 && word == WORD && at_pointer == WORD
    }

    /// Writes register `k` of those no cell may write; or, from 7, raises an
    /// x87 error or reads what a CPU with UMIP keeps from cells.
    pub fn closed(k: usize) {
        // SAFETY: each instruction faults, or changes a register this
        // program does not use.
        unsafe {
            match k {
                0 => asm!("wrpkru", in("eax") 0, in("ecx") 0, in("edx") 0), // PKRU
                1 => asm!("xsetbv", in("eax") 1, in("ecx") 0, in("edx") 0), // XCR0
                2 => asm!("xgetbv", out("eax") _, in("ecx") 0, out("edx") _), // XSAVE state
                3 => asm!("wrfsbase {}", in(reg) 0u64),
                4 => asm!("wrgsbase {}", in(reg) 0u64),
                5 => asm!("mov dr0, {}", in(reg) 0u64),
                6 => asm!("rdpmc", out("eax") _, in("ecx") 0, out("edx") _),
                // 1 / 0 with that x87 error unmasked, and a wait for it.
                7 => asm!("fninit", "fldcw [{}]", "fld1", "fldz", "fdivp", "fwait",
                          in(reg) &0x37bu16),
                // Where descriptor tables are, and which CPU this is.
                8 => asm!("sgdt [{}]", in(reg) &mut [0u64; 2]),
                9 => asm!("sidt [{}]", in(reg) &mut [0u64; 2]),
                10 => asm!("sldt {:e}", out(reg) _),
                11 => asm!("str {:e}", out(reg) _),
                _ => asm!("smsw {:e}", out(reg) _),
            }
        }
    }

    /// Divides 1 by 0 on the x87 with that error unmasked, which leaves it
    /// pending until the next x87 instruction that waits; yields `n` times
    /// and then runs one.
    pub fn pending(n: usize) {
        // SAFETY: only x87 state changes, which nothing else here uses.
        unsafe {
            asm!("fninit", "fldcw [{}]", "fld1", "fldz", "fdivp",
                 in(reg) &0x37bu16, options(nostack));
        }
        super::print(b"pending\n");
        for _ in 0..n {
            super::yield_now();
        }
        super::print(b"waiting\n");
        // SAFETY: as above.
        unsafe { asm!("fwait", options(nostack)) };
        super::print(b"lost\n");
    }

    /// Holds a number on the x87 stack across each of `n` yields, with every
    /// error unmasked.
    pub fn x87(n: usize) {
        let mut sum = 0u32;
        for _ in 0..n {
            // SAFETY: as in `pending`; the stack is empty again below.
            unsafe { asm!("fninit", "fldcw [{}]", "fld1", in(reg) &0x340u16, options(nostack)) };
            super::yield_now();
            // SAFETY: as above; `sum` is a writable word.
            unsafe {
                asm!("fld1", "faddp", "fistp dword ptr [{}]", in(reg) &mut sum, options(nostack))
            };
            super::check(sum == 2, "x87 state changed");
        }
        super::print(b"x87 ok\n");
    }

    pub fn load(selector: usize) {
        static WORDS: [u64; 2] = [0, 8];
        set_pointer(core::ptr::without_provenance(8));
        let (fs, gs): (u64, u64);
        // SAFETY: a segment that starts at 0 or 8 reads one of `WORDS`; at
        // any other place the cell faults or reads another word, which is
        // the test.
        unsafe {
            asm!("mov fs, {s:x}", "mov gs, {s:x}", "mov {}, fs:[{at}]", "mov {}, gs:[{at}]",
                 out(reg) fs, out(reg) gs, s = in(reg) selector, at = in(reg) &WORDS,
                 options(nostack, readonly));
        }
        super::print(match (fs, gs) {
            (0, 0) => b"fs 0 gs 0\n",
            (8, 0) => b"fs 8 gs 0\n",
            _ => b"moved\n",
        });
    }

    /// Loads, in GS or FS, a segment described in this cell's memory: at
    /// 0x1000, in the 64 KiB from 0 a CPU starts with as its local
    /// descriptor table (no cell can map 0 itself).
    pub fn table(gs: bool) {
        const AT: usize = 0x1000;
        let fixed = 0x32; // MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED
        let page = super::syscall(super::nr::MMAP, [AT, 4096, 3, fixed, usize::MAX, 0]);
        super::check(page == AT as isize, "map the table");
        let selector = AT as u32 | 7;
        // SAFETY: the page was just mapped; this program uses no
        // thread-local storage.
        unsafe {
            // User data that starts at 1 MiB.
            (AT as *mut u64).write_volatile(0x00cf_f210_0000_ffff);
            if gs {
                asm!("mov gs, {:x}", in(reg) selector, options(nostack));
            } else {
                asm!("mov fs, {:x}", in(reg) selector, options(nostack));
            }
        }
        super::print(b"loaded\n");
    }

    pub fn set_pointer(to: *const u64) {
        let r = super::syscall(158, [0x1002, to as usize, 0, 0, 0, 0]); // ARCH_SET_FS
        super::check(r == 0, "arch_prctl");
    }

    /// With `unseen`, by loading null, which FS holds already.
    pub fn change_pointer(unseen: bool) {
        let to = if unseen { 0 } else { DATA as u32 };
        // SAFETY: this program uses no thread-local storage.
        unsafe { asm!("mov fs, {:x}", in(reg) to, options(nostack)) };
    }

    pub fn at_pointer() -> u64 {
        let word: u64;
        // SAFETY: the thread pointer is `BLOCK`'s address; were it not, the
        // cell would fault or read another word, which is the test.
        unsafe { asm!("mov {}, fs:[0]", out(reg) word, options(nostack, readonly)) };
        word
    }
}

#[cfg(target_arch = "aarch64")]
mod registers {
    use core::arch::asm;

    pub fn fill() {
        // SAFETY: this program uses no thread-local storage.
        unsafe { asm!("msr tpidr_el0, {}", in(reg) 0x5afe_u64, options(nostack)) };
    }

    pub fn clean() -> bool {
        let (own, ro): (u64, u64);
        // SAFETY: reading the thread pointers has no side effects.
        unsafe {
            asm!("mrs {}, tpidr_el0", "mrs {}, tpidrro_el0", out(reg) own, out(reg) ro,
                 options(nostack));
        }
        own | ro == 0
    }

    /// Writes register `k` of those no cell may write.
    pub fn closed(k: usize) {
        let v = 1u64;
        // SAFETY: each instruction faults, or changes a register this
        // program does not use.
        unsafe {
            match k {
                0 => asm!("msr s3_3_c13_c0_7, {}", in(reg) v), // SCXTNUM_EL0
                1 => asm!("msr s2_3_c0_c4_0, {}", in(reg) v),  // DBGDTR_EL0
                2 => asm!("msr s3_3_c13_c0_5, {}", in(reg) v), // TPIDR2_EL0
                3 => asm!("msr s3_3_c9_c13_0, {}", in(reg) v), // PMCCNTR_EL0
                4 => asm!("msr s3_3_c14_c3_2, {}", in(reg) v), // CNTV_CVAL_EL0
                5 => asm!(".inst 0x2518e3e0"),                 // SVE: ptrue p0.b
                6 => asm!("msr s3_3_c4_c4_2, {}", in(reg) v),  // FPMR
                7 => asm!("msr s3_3_c10_c2_4, {}", in(reg) v), // POR_EL0
                8 => asm!("msr s3_3_c2_c5_1, {}", in(reg) v),  // GCSPR_EL0
                9 => asm!("msr daifset, #2"),
                _ => asm!("msr tpidrro_el0, {}", in(reg) v),
            }
        }
    }

    pub fn load(_selector: usize) {}

    pub fn set_pointer(to: *const u64) {
        // SAFETY: this program uses no thread-local storage.
        unsafe { asm!("msr tpidr_el0, {}", in(reg) to, options(nostack)) };
    }

    pub fn change_pointer(_unseen: bool) {
        set_pointer(core::ptr::null());
    }

    pub fn at_pointer() -> u64 {
        let at: *const u64;
        // SAFETY: reading the thread pointer has no side effects.
        unsafe { asm!("mrs {}, tpidr_el0", out(reg) at, options(nostack)) };
        // Compared, not read: a wrong one may be anything.
        if core::ptr::eq(at, &super::BLOCK) {
            super::BLOCK
        } else {
            0
        }
    }
}

/// The cell's copy generation (design D22 of `add-cell-hierarchy`).
fn generation() -> u64 {
    let path = b"/run/rhizo/generation\0";
    let fd = syscall(
        nr::OPENAT,
        [-100isize as usize, path.as_ptr() as usize, 0, 0, 0, 0],
    );
    check(fd >= 0, "open the generation");
    let mut word = [0u8; 8];
    let n = syscall(
        nr::READ,
        [fd as usize, word.as_mut_ptr() as usize, 8, 0, 0, 0],
    );
    check(n == 8, "read the generation");
    syscall(nr::CLOSE, [fd as usize, 0, 0, 0, 0, 0]);
    u64::from_le_bytes(word)
}

fn copies(rounds: usize, unseen: bool) {
    registers::set_pointer(&BLOCK);
    print(b"ready\n");
    sleep_ns(20_000_000);
    let before = generation();
    print(b"copy\n");
    sleep_ns(20_000_000);
    if generation() == before {
        for _ in 0..rounds {
            registers::change_pointer(unseen);
            yield_now();
        }
        return;
    }
    for _ in 0..rounds {
        check(registers::at_pointer() == BLOCK, "thread pointer changed");
        yield_now();
    }
    print(b"pointer kept\n");
}

fn main() -> i32 {
    let n = arg(2).map_or(100, number);
    match arg(1) {
        Some(b"fill") => {
            for _ in 0..n {
                registers::fill();
                yield_now();
            }
        }
        Some(b"closed") => registers::closed(n),
        Some(b"load") => registers::load(n),
        Some(b"copies") => copies(n, arg(3).is_some()),
        #[cfg(target_arch = "x86_64")]
        Some(b"pending") => registers::pending(n),
        #[cfg(target_arch = "x86_64")]
        Some(b"x87") => registers::x87(n),
        #[cfg(target_arch = "x86_64")]
        Some(b"table") => registers::table(arg(2) == Some(b"gs")),
        _ => {
            for _ in 0..n {
                check(registers::clean(), "another cell's register");
                yield_now();
            }
            print(b"registers clean\n");
        }
    }
    0
}

rhizo_cells::entry!(main);
