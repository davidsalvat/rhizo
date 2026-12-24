//! Reads the start of the mmap area without mapping anything: another cell
//! may have mapped it in its own space, never in this one. With `kv` it
//! reads the start of the range kept for a suspended cell's model KV, where
//! a running cell has nothing.
#![no_std]
#![no_main]

use rhizo_cells::arg;

fn main() -> i32 {
    let at: u64 = match arg(1) {
        Some(b"kv") => 0x0000_7f00_0000_0000,
        _ => 0x0000_4000_0000_0000,
    };
    // SAFETY: deliberately invalid; the fault ends the program.
    let v = unsafe { core::ptr::read_volatile(at as *const u64) };
    v as i32
}

rhizo_cells::entry!(main);
