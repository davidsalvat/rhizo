//! `MADV_DONTNEED` under writers (spec `linux-abi`, change
//! `add-bun-workload`). Fills three 2 MiB pages and prints `filled`; with
//! `stay` it then waits for a byte of input, for the host to make something
//! else share them; with `late` it waits so before it fills them, still zero,
//! and then a page of each 256 and those looked at, too few for a split page
//! to be joined again.
//! Then it gives the advice on the second, and over and
//! over on all but the first and last 4 KiB of the three, while two threads
//! on other CPUs write there: what no thread writes reads zero, also to
//! them, the two ends keep their bytes, and what a thread writes once the
//! call returned stays. It prints `advice ok`.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use rhizo_cells::{arg, check, join, nr, print, read_full, spawn_thread, syscall};

const STACK: usize = 16 * 1024;
const THREADS: usize = 2;
const PAGE: usize = 4096;
const LARGE: usize = 2 << 20;
const PAGES: usize = 3 * LARGE / PAGE;
const ROUNDS: u64 = 4;
const DONTNEED: usize = 4;

#[repr(C, align(16))]
struct Stacks([[u8; STACK]; THREADS]);

static mut STACKS: Stacks = Stacks([[0; STACK]; THREADS]);
/// One identifier word per thread, cleared by the kernel at exit.
static TIDS: [AtomicU32; THREADS] = [const { AtomicU32::new(0) }; THREADS];
static BASE: AtomicUsize = AtomicUsize::new(0);
/// The calls returned, and the last of them each thread wrote after.
static RETURNED: AtomicU64 = AtomicU64::new(0);
static WROTE: [AtomicU64; THREADS] = [const { AtomicU64::new(0) }; THREADS];

/// The first word of page `page`.
fn word(page: usize) -> &'static AtomicU64 {
    // SAFETY: a page of the mapping, whose first word is aligned and only
    // used as this atomic.
    unsafe { &*((BASE.load(Ordering::Acquire) + page * PAGE) as *const AtomicU64) }
}

/// The pages thread `i` writes: in the whole 2 MiB page and in a split one.
fn written(i: usize) -> [usize; 2] {
    [700 + i, 20 + i]
}

/// Pages both threads read, and the call that zeros each. Nobody writes them
/// after the start: they are shared until then, as a write takes a copy.
const READ: [(usize, u64); 2] = [(720, 1), (40, 2)];

/// The pages call `round` is on. The first splits no page at its ends, for
/// which the kernel would stop the other CPUs anyway.
fn advised(round: u64) -> core::ops::Range<usize> {
    if round == 1 { 512..1024 } else { 1..PAGES - 1 }
}

extern "C" fn writer(i: usize) -> usize {
    loop {
        let returned = RETURNED.load(Ordering::Acquire);
        for (page, call) in READ {
            let read = word(page).load(Ordering::Relaxed);
            let before = returned < call && read == page as u64 + 1;
            check(read == 0 && returned + 1 >= call || before, "a stale read");
        }
        for page in written(i) {
            word(page).store(returned + 1, Ordering::Relaxed);
        }
        WROTE[i].store(returned + 1, Ordering::Release);
        if returned == ROUNDS {
            return 0;
        }
    }
}

/// Waits until both threads wrote after call `calls` returned.
fn wait_for(calls: u64) {
    for wrote in &WROTE {
        while wrote.load(Ordering::Acquire) != calls + 1 {
            syscall(nr::SCHED_YIELD, [0; 6]);
        }
    }
}

fn main() -> i32 {
    let map = [0, PAGES * PAGE + LARGE, 3, 0x22, usize::MAX, 0];
    let at = syscall(nr::MMAP, map);
    check(at > 0, "mmap");
    BASE.store((at as usize).next_multiple_of(LARGE), Ordering::Release);
    let fill = |page: usize| word(page).store(page as u64 + 1, Ordering::Relaxed);
    let others = |round| advised(round).filter(|p| (0..THREADS).all(|i| !written(i).contains(p)));
    let input = || check(read_full(0, &mut [0]) == 1, "input");
    let late = arg(1) == Some(b"late");
    if late {
        input();
    }
    let looked_at = |p: usize| p == PAGES - 1 || READ.iter().any(|&(page, _)| page == p);
    (0..PAGES)
        .filter(|&p| !late || p % 256 == 0 || looked_at(p))
        .for_each(fill);
    print(b"filled\n");
    if arg(1) == Some(b"stay") {
        input();
    }
    for (i, tid) in TIDS.iter().enumerate() {
        // SAFETY: only the address is taken; each stack is one thread's.
        let stack = unsafe { core::ptr::addr_of_mut!(STACKS.0[i]) as usize + STACK };
        check(spawn_thread(writer, i, stack, 0, tid) > 0, "clone");
    }
    wait_for(0);
    for round in 1..=ROUNDS {
        let pages = advised(round);
        let (at, len) = (word(pages.start).as_ptr() as usize, pages.len() * PAGE);
        let done = syscall(nr::MADVISE, [at, len, DONTNEED, 0, 0, 0]);
        check(done == 0, "madvise");
        RETURNED.store(round, Ordering::Release);
        wait_for(round);
        let read = |page: usize| word(page).load(Ordering::Relaxed);
        check(others(round).all(|p| read(p) == 0), "zeros");
        for page in [0, PAGES - 1] {
            check(read(page) == page as u64 + 1, "the ends");
        }
        for i in 0..THREADS {
            check(written(i).iter().all(|&p| read(p) == round + 1), "a write");
        }
        let kept = |p: &usize| READ.iter().all(|&(page, _)| page != *p);
        others(round).filter(kept).for_each(fill);
    }
    TIDS.iter().for_each(join);
    print(b"advice ok\n");
    0
}

rhizo_cells::entry!(main);
