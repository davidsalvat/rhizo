//! How deep the boot CPU's kernel stack went (control kernels): the stack
//! is painted with a pattern at boot, and at the power off the kernel says
//! how many bytes of it were ever written. The `control` test step reads
//! that line and fails while the margin left above the guard page is
//! smaller than it asks, so a deeper request path shows in a test, not as
//! a fault in the guard page.

use crate::arch;
use crate::arch::console::BootConsole;
use core::fmt::Write;
use rhizo_hal::ConsoleWriter;
use rhizo_mm::FRAME_SIZE;

/// What an untouched word of the stack holds.
const PAINT: u64 = 0x5354_4143_4b50_4149;
/// Bytes left unpainted below the painter's own frame.
const SPARE: u64 = 1024;

/// The boot CPU's kernel stack: its lowest address and its top.
fn bounds() -> (u64, u64) {
    let bottom = arch::boot::layout::stack_guard() + FRAME_SIZE;
    (bottom, bottom + arch::boot::KERNEL_STACK_SIZE as u64)
}

/// Paints the part of the stack below the caller's frame.
#[inline(never)]
pub fn paint() {
    let marker = 0u8;
    let here = core::hint::black_box(core::ptr::addr_of!(marker)) as u64;
    let (bottom, _) = bounds();
    let mut word = bottom;
    while word < (here - SPARE) & !7 {
        // SAFETY: `word` is 8-byte aligned and lies in the boot CPU's kernel
        // stack (mapped, writable), at least `SPARE` bytes below this
        // function's frame, the deepest one in use: nothing lives there.
        unsafe { core::ptr::write_volatile(word as *mut u64, PAINT) };
        word += 8;
    }
}

/// Says on the console how many bytes of the stack were ever used.
pub fn report() {
    let (bottom, top) = bounds();
    let mut word = bottom;
    // SAFETY: `word` stays 8-byte aligned inside the boot CPU's kernel
    // stack, below the caller's frame, which only this CPU writes.
    while word < top && unsafe { core::ptr::read_volatile(word as *const u64) } == PAINT {
        word += 8;
    }
    let _ = writeln!(
        ConsoleWriter(&mut BootConsole),
        "kernel stack: {} of {} bytes used",
        top - word,
        top - bottom
    );
}
