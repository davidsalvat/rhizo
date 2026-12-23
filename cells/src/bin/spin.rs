//! Spins without a system call: only preemption can stop it. Forever, or,
//! given `N`, for `N` million rounds before it exits with 0 (CPU-bound work
//! for the multi-core tests and benchmarks). Given `ms N`, it prints
//! `spinning`, spins for `N` milliseconds, reading only the clock, and
//! sleeps an hour.
#![no_std]
#![no_main]

use rhizo_cells::{arg, now_ns, print, sleep_ns};

fn number(n: &[u8]) -> u64 {
    n.iter()
        .fold(0, |v, d| v * 10 + d.wrapping_sub(b'0') as u64 % 10)
}

fn main() -> i32 {
    if let Some(ms) = arg(2) {
        print(b"spinning\n");
        let end = now_ns() + number(ms) * 1_000_000;
        while now_ns() < end {}
        sleep_ns(3_600_000_000_000);
        return 0;
    }
    let rounds = arg(1).map(|n| number(n) * 1_000_000);
    let mut n: u64 = 0;
    loop {
        // SAFETY: a volatile write to a local keeps the loop from being
        // optimized away.
        unsafe { core::ptr::write_volatile(&mut n, n.wrapping_add(1)) };
        if rounds.is_some_and(|r| n >= r) {
            return 0;
        }
    }
}

rhizo_cells::entry!(main);
