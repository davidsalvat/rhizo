//! Prints what the cell learns of the CPU (change `add-cpu-profile`): on
//! AArch64 `MIDR_EL1`, which the kernel answers; on x86_64 the eight
//! `CPUID` words of `rhizo_cell::cpu` (leaf 1 ECX and EDX, leaf 7
//! subleaf 0 EBX, ECX and EDX, subleaf 1 EAX, leaf `0x8000_0001` ECX and
//! EDX), as the instruction returns them. One line, in hexadecimal.
#![no_std]
#![no_main]

use rhizo_cells::print;

fn hex(value: u64, out: &mut [u8; 17]) -> &[u8] {
    out[16] = b' ';
    let mut i = 16;
    let mut v = value;
    loop {
        i -= 1;
        out[i] = b"0123456789abcdef"[(v & 0xf) as usize];
        v >>= 4;
        if v == 0 {
            break;
        }
    }
    &out[i..]
}

fn main() -> i32 {
    let mut buf = [0u8; 17];
    #[cfg(target_arch = "aarch64")]
    {
        let midr: u64;
        // SAFETY: an ID register read, which the kernel answers for EL0.
        unsafe { core::arch::asm!("mrs {}, midr_el1", out(reg) midr, options(nomem, nostack)) };
        print(b"midr ");
        print(hex(midr, &mut buf));
    }
    #[cfg(target_arch = "x86_64")]
    {
        use core::arch::x86_64::__cpuid_count;
        print(b"cpuid ");
        let max = __cpuid_count(0, 0).eax;
        let ext = __cpuid_count(0x8000_0000, 0).eax;
        let sub = if max >= 7 { __cpuid_count(7, 0).eax } else { 0 };
        let l1 = __cpuid_count(1, 0);
        let l7 = __cpuid_count(7, 0);
        let l71 = __cpuid_count(7, 1);
        let e1 = __cpuid_count(0x8000_0001, 0);
        let words = [
            l1.ecx,
            l1.edx,
            if max >= 7 { l7.ebx } else { 0 },
            if max >= 7 { l7.ecx } else { 0 },
            if max >= 7 { l7.edx } else { 0 },
            if max >= 7 && sub >= 1 { l71.eax } else { 0 },
            if ext >= 0x8000_0001 { e1.ecx } else { 0 },
            if ext >= 0x8000_0001 { e1.edx } else { 0 },
        ];
        for w in words {
            print(hex(w as u64, &mut buf));
        }
    }
    print(b"\n");
    0
}

rhizo_cells::entry!(main);
