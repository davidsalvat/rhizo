//! Spins without a system call: only preemption can stop it. Forever, or,
//! given `N`, for `N` million rounds before it exits with 0 (CPU-bound work
//! for the multi-core tests and benchmarks). Given `ms N`, it prints
//! `spinning`, spins for `N` milliseconds, reading only the clock, and
//! sleeps an hour. Given `gap N`, it reads the clock for `N` milliseconds
//! and prints the longest time between two readings, and all those over
//! 100 µs together, in microseconds: what it waited for the CPU. Given
//! `loud`, it prints a dot every millisecond for ever, computing between two.
#![no_std]
#![no_main]

use rhizo_cells::{arg, now_ns, print, sleep_ns};

fn number(n: &[u8]) -> u64 {
    n.iter()
        .fold(0, |v, d| v * 10 + d.wrapping_sub(b'0') as u64 % 10)
}

fn main() -> i32 {
    if let (Some(b"gap"), Some(ms)) = (arg(1), arg(2)) {
        let (mut last, mut longest, mut waited) = (now_ns(), 0, 0);
        let end = last + number(ms) * 1_000_000;
        while last < end {
            let now = now_ns();
            longest = longest.max(now - last);
            if now - last > 100_000 {
                waited += now - last;
            }
            last = now;
        }
        for ns in [longest, waited] {
            let (mut digits, mut at) = ([b' '; 20], 19);
            let mut us = ns / 1000;
            while us > 0 || at == 19 {
                at -= 1;
                digits[at] = b'0' + (us % 10) as u8;
                us /= 10;
            }
            print(&digits[at..]);
        }
        return 0;
    }
    if arg(1) == Some(b"loud") {
        loop {
            print(b".");
            let end = now_ns() + 1_000_000;
            while now_ns() < end {}
        }
    }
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
