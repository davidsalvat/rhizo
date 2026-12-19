//! Touches stack well below the page a cell starts with (change
//! `lazy-cell-stack`): fills 48 frames of 1 KiB of stack with a pattern,
//! prints `deep` and sleeps 20 ms (where a host forks it, freezes it or
//! suspends it), then fills 512 more frames below them, checks every frame
//! as the calls return and prints `deep ok`.
#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use rhizo_cells::{check, print, sleep_ns};

/// Words of one frame's buffer: 1 KiB.
const WORDS: usize = 128;

fn pattern(depth: usize, i: usize) -> u64 {
    ((depth as u64) << 32) | (i as u64 * 0x9e37)
}

/// Fills a frame, calls itself `depth - 1` times more, runs `bottom` in the
/// last one, then checks its frame as it returns.
#[inline(never)]
fn frames(depth: usize, bottom: &dyn Fn()) -> bool {
    let mut words = [0u64; WORDS];
    for (i, w) in words.iter_mut().enumerate() {
        // SAFETY: `w` points into `words`, a live local array.
        unsafe { write_volatile(w, pattern(depth, i)) };
    }
    let below = if depth > 1 {
        frames(depth - 1, bottom)
    } else {
        bottom();
        true
    };
    // SAFETY: as above.
    below && (0..WORDS).all(|i| unsafe { read_volatile(&words[i]) } == pattern(depth, i))
}

fn main() -> i32 {
    let ok = frames(48, &|| {
        print(b"deep\n");
        sleep_ns(20_000_000);
        check(frames(512, &|| {}), "the deeper frames changed");
    });
    check(ok, "the first frames changed");
    print(b"deep ok\n");
    0
}

rhizo_cells::entry!(main);
