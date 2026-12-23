//! Reads a performance counter: they are the kernel's, so the cell must be
//! killed (spec `isolation`, "Performance counters stay the kernel's").
#![no_std]
#![no_main]

fn main() -> i32 {
    let count: u64;
    // SAFETY: deliberately refused; the exception ends the program.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("mrs {}, pmccntr_el0", out(reg) count, options(nomem, nostack))
    };
    // SAFETY: as above; counter 0 (AMD) and the first programmable one
    // (Intel) have the same number.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let low: u32;
        core::arch::asm!("rdpmc", in("ecx") 0, out("eax") low, out("edx") _, options(nomem, nostack));
        count = low as u64;
    };
    count as i32
}

rhizo_cells::entry!(main);
