//! Memory calls of two threads on one range (spec `scheduling`, "Memory
//! mapped behind a cut unmapping"): one unmaps 8 MiB of small pages while
//! the other maps the same 8 MiB anew. Whichever comes first, none of the
//! new memory is there afterwards, or all of it. Prints how many of the
//! rounds left it whole, or `torn` and the round.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use rhizo_cells::{check, join, nr, print, spawn_thread, syscall, yield_now};

const LEN: usize = 8 << 20;
const PART: usize = 2 << 20;
const ROUNDS: u32 = 100;
const STACK: usize = 16 * 1024;

#[repr(C, align(16))]
struct Stack([u8; STACK]);

static mut OTHER: Stack = Stack([0; STACK]);
static TID: AtomicU32 = AtomicU32::new(0);
static RANGE: AtomicUsize = AtomicUsize::new(0);
/// The round whose unmapping is about to start, and the last whose mapping
/// ended.
static STARTED: AtomicU32 = AtomicU32::new(0);
static MAPPED: AtomicU32 = AtomicU32::new(0);

fn map(at: usize, len: usize, prot: usize, fixed: usize) -> usize {
    let r = syscall(nr::MMAP, [at, len, prot, 0x22 | fixed, usize::MAX, 0]);
    check(r > 0, "mmap");
    r as usize
}

fn unmap(at: usize) {
    check(syscall(nr::MUNMAP, [at, LEN, 0, 0, 0, 0]) == 0, "munmap");
}

extern "C" fn mapper(_: usize) -> usize {
    for round in 1..=ROUNDS {
        while STARTED.load(Ordering::Acquire) != round {
            yield_now();
        }
        // From the start of the unmapping to its end, over the rounds.
        for _ in 0..(round % 10) * 2000 {
            core::hint::spin_loop();
        }
        map(RANGE.load(Ordering::Relaxed), LEN, 3, 0x10);
        MAPPED.store(round, Ordering::Release);
    }
    0
}

/// Whether the kernel can write at `at`.
fn mapped(at: usize) -> bool {
    syscall(nr::CLOCK_GETTIME, [1, at, 0, 0, 0, 0]) == 0
}

fn print_number(n: u32) {
    let digit = |d: u32| b'0' + (n / d % 10) as u8;
    print(&[digit(100), digit(10), digit(1), b'\n']);
}

fn main() -> i32 {
    // Room for the range at a boundary of large pages.
    let at = map(0, LEN + PART, 0, 0).next_multiple_of(PART);
    RANGE.store(at, Ordering::Relaxed);
    let stack = core::ptr::addr_of_mut!(OTHER) as usize + STACK;
    check(spawn_thread(mapper, 0, stack, 0, &TID) > 0, "clone");
    let mut whole = 0;
    for round in 1..=ROUNDS {
        // What the last round left, then half a large page at a time: small
        // pages.
        unmap(at);
        for i in (0..LEN).step_by(PART / 2) {
            map(at + i, PART / 2, 3, 0x10);
        }
        STARTED.store(round, Ordering::Release);
        unmap(at);
        while MAPPED.load(Ordering::Acquire) != round {
            yield_now();
        }
        let parts = (0..LEN).step_by(PART).filter(|i| mapped(at + i)).count();
        if parts != 0 && parts != LEN / PART {
            print(b"torn ");
            print_number(round);
            return 1;
        }
        whole += u32::from(parts != 0);
    }
    join(&TID);
    print(b"whole ");
    print_number(whole);
    0
}

rhizo_cells::entry!(main);
