//! Memory calls of two threads on one range (spec `scheduling`, "Memory
//! mapped behind a cut unmapping"): one unmaps 8 MiB of small pages while
//! the other maps the same 8 MiB anew. Whichever comes first, none of the
//! new memory is there afterwards, or all of it. Goes on until the host ends
//! it, or prints `torn` and exits with 1.
//! `over`: one maps the 8 MiB anew over itself, maps and unmaps others, grows
//! its heap and changes permissions, while the other reads: it never meets a
//! hole, and new memory is all zero.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use rhizo_cells::{arg, check, nr, print, spawn_thread, syscall, yield_now};

const MPROTECT: usize = if cfg!(target_arch = "x86_64") {
    10
} else {
    226
};

const LEN: usize = 8 << 20;
const PART: usize = 2 << 20;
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
    for round in 1.. {
        while STARTED.load(Ordering::Acquire) != round {
            yield_now();
        }
        // Soon after the unmapping began: before its end on any machine.
        for _ in 0..(round % 10) * 20 {
            core::hint::spin_loop();
        }
        map(RANGE.load(Ordering::Relaxed), LEN, 3, 0x10);
        MAPPED.store(round, Ordering::Release);
    }
    0
}

extern "C" fn reader(_: usize) -> usize {
    let at = RANGE.load(Ordering::Relaxed);
    loop {
        for i in (0..LEN).step_by(4096) {
            // SAFETY: the range is always mapped, or a fault waits until it is.
            let byte = unsafe { ((at + i) as *const u8).read_volatile() };
            check(byte <= 1, "read");
        }
    }
}

/// Checks that the 8 MiB at `at` are zero, then writes in each page.
fn fresh(at: usize) {
    for i in (0..LEN).step_by(4096) {
        let page = (at + i) as *mut u8;
        // SAFETY: mapped, readable and writable, and nobody else writes there.
        unsafe {
            check(page.read_volatile() == 0, "not fresh");
            page.write_volatile(1);
        }
    }
}

/// `over`.
fn over(at: usize) -> i32 {
    let brk = |to: usize| syscall(nr::BRK, [to, 0, 0, 0, 0, 0]) as usize;
    let heap = brk(0).next_multiple_of(4096);
    loop {
        map(at, LEN, 3, 0x10);
        fresh(at);
        for prot in [1, 7, 3] {
            let r = syscall(MPROTECT, [at, LEN, prot, 0, 0, 0]);
            check(r == 0, "mprotect");
        }
        let other = map(0, LEN, 3, 0);
        fresh(other);
        unmap(other);
        check(brk(heap + LEN) == heap + LEN, "brk");
        fresh(heap);
        check(brk(heap) == heap, "brk");
    }
}

/// Whether the kernel can write at `at`.
fn mapped(at: usize) -> bool {
    syscall(nr::CLOCK_GETTIME, [1, at, 0, 0, 0, 0]) == 0
}

fn main() -> i32 {
    // Room for the range at a boundary of large pages.
    let at = map(0, LEN + PART, 0, 0).next_multiple_of(PART);
    RANGE.store(at, Ordering::Relaxed);
    let stack = core::ptr::addr_of_mut!(OTHER) as usize + STACK;
    if arg(1).is_some() {
        map(at, LEN, 3, 0x10);
        check(spawn_thread(reader, 0, stack, 0, &TID) > 0, "clone");
        return over(at);
    }
    check(spawn_thread(mapper, 0, stack, 0, &TID) > 0, "clone");
    for round in 1.. {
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
            print(b"torn\n");
            return 1;
        }
    }
    0
}

rhizo_cells::entry!(main);
