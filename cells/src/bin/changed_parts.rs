//! Parts of 2 MiB pages changed under writers (spec `linux-abi`, change
//! `add-bun-workload`). While two threads count in words of eight such
//! pages, the first thread makes 16 KiB of each read only and writable
//! again, and unmaps another 16 KiB: no count is lost, and every other page
//! keeps its bytes. It prints `counts ok`.
//!
//! Then a thread keeps writing 16 KiB of another such page while the first
//! unmaps them, or with `ro` makes them read only, and raises a flag. The
//! writer looks at the flag before each write, so a write that succeeds
//! after it saw the flag used a stale translation: it prints `stale write`
//! and exits with 1. Otherwise its next write faults and ends the cell.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use rhizo_cells::{arg, check, exit, join, nr, print, spawn_thread, syscall};

const STACK: usize = 16 * 1024;
const THREADS: usize = 3;
const PAGE: usize = 4096;
const LARGE: usize = 2 << 20;
const REGIONS: usize = 8;
/// The 4 KiB pages changed and taken away in each region.
const CHANGED: usize = 16;
const GONE: usize = 32;
const PART: usize = 4;

#[repr(C, align(16))]
struct Stacks([[u8; STACK]; THREADS]);

static mut STACKS: Stacks = Stacks([[0; STACK]; THREADS]);
/// One identifier word per thread, cleared by the kernel at exit.
static TIDS: [AtomicU32; THREADS] = [const { AtomicU32::new(0) }; THREADS];
static BASE: AtomicUsize = AtomicUsize::new(0);
static STOP: AtomicU32 = AtomicU32::new(0);
static ROUNDS: [AtomicU64; THREADS] = [const { AtomicU64::new(0) }; THREADS];

fn start(i: usize, f: extern "C" fn(usize) -> usize) {
    // SAFETY: only the address is taken; each stack belongs to one thread.
    let stack = unsafe { core::ptr::addr_of_mut!(STACKS.0[i]) as usize + STACK };
    check(spawn_thread(f, i, stack, 0, &TIDS[i]) > 0, "clone");
}

fn map(len: usize) -> usize {
    let at = syscall(nr::MMAP, [0, len, 3, 0x22, usize::MAX, 0]);
    check(at > 0, "mmap");
    at as usize
}

fn protect(at: usize, protection: usize) {
    let done = syscall(nr::MPROTECT, [at, PART * PAGE, protection, 0, 0, 0]);
    check(done == 0, "mprotect");
}

fn unmap(at: usize) {
    let done = syscall(nr::MUNMAP, [at, PART * PAGE, 0, 0, 0, 0]);
    check(done == 0, "munmap");
}

/// The first word of page `page` of the region at `base`.
fn word(base: usize, page: usize) -> &'static AtomicU64 {
    // SAFETY: callers name pages mapped at that time, whose first word is
    // aligned and only used as this atomic.
    unsafe { &*((base + page * PAGE) as *const AtomicU64) }
}

/// What the first thread writes in page `page` of region `region`.
fn mark(region: usize, page: usize) -> u64 {
    (region << 32 | page << 8 | 0x5a) as u64
}

/// The pages thread `i` counts in: beside the parts changed, and far away.
fn counted(i: usize) -> [usize; 3] {
    [CHANGED + PART + i, GONE + PART + i, 500 + i]
}

/// Waits until thread `i` went around once more in full.
fn wait_round(i: usize) {
    let from = ROUNDS[i].load(Ordering::Acquire);
    while ROUNDS[i].load(Ordering::Acquire) < from + 2 {
        syscall(nr::SCHED_YIELD, [0; 6]);
    }
}

extern "C" fn counter(i: usize) -> usize {
    let base = BASE.load(Ordering::Acquire);
    let mut count = 0;
    while STOP.load(Ordering::Relaxed) == 0 {
        for region in 0..REGIONS {
            for page in counted(i) {
                let was = word(base + region * LARGE, page).fetch_add(1, Ordering::Relaxed);
                check(was == mark(region, page) + count, "a count was lost");
            }
        }
        count += 1;
        ROUNDS[i].store(count, Ordering::Release);
    }
    0
}

fn counts() {
    let base = map((REGIONS + 1) * LARGE).next_multiple_of(LARGE);
    for region in 0..REGIONS {
        for page in 0..LARGE / PAGE {
            word(base + region * LARGE, page).store(mark(region, page), Ordering::Relaxed);
        }
    }
    BASE.store(base, Ordering::Release);
    (0..2).for_each(|i| start(i, counter));
    (0..2).for_each(wait_round);
    for region in 0..REGIONS {
        let at = base + region * LARGE;
        protect(at + CHANGED * PAGE, 1);
        let read = word(at, CHANGED).load(Ordering::Relaxed);
        check(read == mark(region, CHANGED), "read only, with its bytes");
        protect(at + CHANGED * PAGE, 3);
        word(at, CHANGED).store(mark(region, CHANGED), Ordering::Relaxed);
        unmap(at + GONE * PAGE);
        // Likely the frames just given back: nobody else writes them.
        let fresh = map(PART * PAGE);
        for page in 0..PART {
            check(word(fresh, page).swap(7, Ordering::Relaxed) == 0, "zeroed");
        }
        (0..2).for_each(wait_round);
        for page in 0..PART {
            check(word(fresh, page).load(Ordering::Relaxed) == 7, "its own");
        }
        unmap(fresh);
    }
    STOP.store(1, Ordering::Relaxed);
    (0..2).for_each(|i| join(&TIDS[i]));
    for region in 0..REGIONS {
        for page in (0..LARGE / PAGE).filter(|p| !(GONE..GONE + PART).contains(p)) {
            let more = (0..2).find(|&i| counted(i).contains(&page));
            let more = more.map_or(0, |i| ROUNDS[i].load(Ordering::Relaxed));
            let read = word(base + region * LARGE, page).load(Ordering::Relaxed);
            check(read == mark(region, page) + more, "every page's bytes");
        }
    }
    print(b"counts ok\n");
}

extern "C" fn writer(i: usize) -> usize {
    let base = BASE.load(Ordering::Acquire);
    let mut n = 0;
    loop {
        let changed = STOP.load(Ordering::Acquire);
        word(base, CHANGED + n % PART).store(1, Ordering::Relaxed);
        if changed != 0 {
            print(b"stale write\n");
            exit(1);
        }
        n += 1;
        ROUNDS[i].store(n as u64, Ordering::Release);
    }
}

fn main() -> i32 {
    counts();
    STOP.store(0, Ordering::Relaxed);
    let base = map(2 * LARGE).next_multiple_of(LARGE);
    BASE.store(base, Ordering::Release);
    start(2, writer);
    while ROUNDS[2].load(Ordering::Acquire) < 10_000 {
        syscall(nr::SCHED_YIELD, [0; 6]);
    }
    match arg(1) {
        Some(b"ro") => protect(base + CHANGED * PAGE, 1),
        _ => unmap(base + CHANGED * PAGE),
    }
    STOP.store(1, Ordering::Release);
    // The writer faults and ends the cell.
    loop {
        syscall(nr::SCHED_YIELD, [0; 6]);
    }
}

rhizo_cells::entry!(main);
