//! Holds written memory for the suspend/resume and fork benchmarks: maps
//! argument 2 MiB (default 8), fills it, prints `filled`, yields; then reads
//! back every page (argument 1 `all`, the default), only the first one
//! (`one`), or writes every page (`write`) or only the first (`first`),
//! prints `checked`, yields, and exits. With `hold` as argument 3 it
//! sleeps an hour instead of its first yield, keeping its memory until the
//! host wakes it (`memory_pressure_fails_cells_not_the_kernel`). With
//! `await` it is driven by the host instead (change `diff-save`): it
//! waits until `/run/rhizo/cell/go` is there, writes its first page and
//! prints `wrote`; waits until `/run/rhizo/cell/check` is there, reads
//! back every page, the first one written, and prints `checked`. With
//! `half` it writes the first page of every 2 MiB and unmaps the second
//! half of each, then prints `checked`, yields, and exits. With `two`
//! (or `twomany`) two threads write 8 (or 40) pages each of the first
//! 2 MiB, interleaved and starting together (change `smaller-diffs`,
//! design D1), then every page is read back, `checked` printed, and it
//! yields and exits. With `wipe` it marks the last 4 KiB page of the
//! first 2 MiB `MADV_WIPEONFORK`, writes the first 40 pages, prints
//! `checked` and yields; then reads back every page but the marked one
//! and exits. With `beat` as argument 1 it maps, writes and unmaps a
//! page every 200 ms, for ever.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use rhizo_cells::{arg, check, join, nr, print, sleep_ns, spawn_thread, syscall, yield_now};

const AT_FDCWD: usize = -100isize as usize;
#[cfg(target_arch = "aarch64")]
const FACCESSAT: usize = 48;
#[cfg(target_arch = "x86_64")]
const FACCESSAT: usize = 269;

/// Yields until `path` (ending in a zero byte) is there, with no bound
/// of its own: the host's wait for the next line bounds it.
fn until_there(path: &[u8]) {
    while syscall(FACCESSAT, [AT_FDCWD, path.as_ptr() as usize, 0, 0, 0, 0]) != 0 {
        yield_now();
    }
}

/// The second thread's stack, mapped when it starts: a static one would
/// add its pages to every `ballast` snapshot, which the snapshot
/// benchmarks count.
const STACK: usize = 16 * 1024;

static TID: AtomicU32 = AtomicU32::new(0);
static READY: AtomicU32 = AtomicU32::new(0);
static WORDS: AtomicUsize = AtomicUsize::new(0);
static PER_THREAD: AtomicUsize = AtomicUsize::new(0);

/// Thread `i` of mode `two`: once both are ready, adds one to pages
/// `2k + i` of the mapping.
extern "C" fn writer(i: usize) -> usize {
    READY.fetch_add(1, Ordering::AcqRel);
    while READY.load(Ordering::Acquire) < 2 {
        yield_now();
    }
    let words = WORDS.load(Ordering::Acquire) as *mut u64;
    for k in 0..PER_THREAD.load(Ordering::Acquire) {
        // SAFETY: inside the mapping, which outlives both threads.
        let w = unsafe { words.add((2 * k + i) * 512) };
        // SAFETY: as above.
        unsafe { w.write_volatile(w.read_volatile() + 1) };
    }
    0
}

/// Mode `two` (`n` 8) or `twomany` (40) on the mapping at `words` of
/// `size` bytes. Apart from `main`, whose loop over every page the
/// snapshot benchmarks count instruction by instruction.
#[inline(never)]
fn two(words: *mut u64, size: usize, n: usize) {
    WORDS.store(words as usize, Ordering::Release);
    PER_THREAD.store(n, Ordering::Release);
    let stack = syscall(nr::MMAP, [0, STACK, 3, 0x22, usize::MAX, 0]);
    check(stack > 0, "mmap");
    check(
        spawn_thread(writer, 1, stack as usize + STACK, 0, &TID) > 0,
        "clone",
    );
    writer(0);
    join(&TID);
    for page in 0..size / 4096 {
        // SAFETY: inside the mapping.
        let v = unsafe { words.add(page * 512).read_volatile() };
        check(
            v == page as u64 + 1 + (page < 2 * n) as u64,
            "page contents",
        );
    }
    print(b"checked\n");
    yield_now();
}

/// Mode `wipe` on the mapping at `words` of `size` bytes, apart from
/// `main` as [`two`] is.
#[inline(never)]
fn wipe(words: *mut u64, size: usize) -> i32 {
    const MADV_WIPEONFORK: usize = 18;
    let marked = 511;
    let at = words as usize + marked * 4096;
    let advice = [at, 4096, MADV_WIPEONFORK, 0, 0, 0];
    check(syscall(nr::MADVISE, advice) == 0, "madvise");
    for page in 0..40 {
        // SAFETY: inside the mapping.
        let w = unsafe { words.add(page * 512) };
        // SAFETY: as above.
        unsafe { w.write_volatile(w.read_volatile() + 1) };
    }
    print(b"checked\n");
    yield_now();
    for page in (0..size / 4096).filter(|&p| p != marked) {
        // SAFETY: inside the mapping.
        let v = unsafe { words.add(page * 512).read_volatile() };
        check(v == page as u64 + 1 + (page < 40) as u64, "page contents");
    }
    0
}

fn main() -> i32 {
    if arg(1) == Some(b"beat") {
        // A heartbeat: a page mapped, written and unmapped every 200 ms.
        loop {
            let p = syscall(nr::MMAP, [0, 4096, 3, 0x22, usize::MAX, 0]);
            check(p > 0, "mmap");
            // SAFETY: inside the mapping.
            unsafe { (p as *mut u64).write_volatile(1) };
            check(
                syscall(nr::MUNMAP, [p as usize, 4096, 0, 0, 0, 0]) == 0,
                "munmap",
            );
            sleep_ns(200_000_000);
        }
    }
    let mib = arg(2).map_or(8, |a| {
        a.iter().fold(0, |n, &d| n * 10 + (d - b'0') as usize)
    });
    let size = mib << 20;
    let p = syscall(nr::MMAP, [0, size, 3, 0x22, usize::MAX, 0]);
    check(p > 0, "mmap");
    let words = p as *mut u64;
    for page in 0..size / 4096 {
        // SAFETY: inside the mapping.
        unsafe { words.add(page * 512).write_volatile(page as u64 + 1) };
    }
    print(b"filled\n");
    match arg(3) {
        Some(b"hold") => sleep_ns(3_600_000_000_000),
        _ => yield_now(),
    }
    let mode = arg(1).unwrap_or(b"all");
    if mode == b"await" {
        until_there(b"/run/rhizo/cell/go\0");
        // SAFETY: inside the mapping.
        unsafe { words.write_volatile(2) };
        print(b"wrote\n");
        until_there(b"/run/rhizo/cell/check\0");
        for page in 0..size / 4096 {
            // SAFETY: inside the mapping.
            let v = unsafe { words.add(page * 512).read_volatile() };
            check(v == page as u64 + 1 + (page == 0) as u64, "page contents");
        }
        print(b"checked\n");
        return 0;
    }
    if mode == b"two" || mode == b"twomany" {
        two(words, size, if mode == b"two" { 8 } else { 40 });
        return 0;
    }
    if mode == b"wipe" {
        return wipe(words, size);
    }
    if mode == b"half" {
        for at in (p as usize..p as usize + size).step_by(2 << 20) {
            // SAFETY: inside the mapping.
            unsafe { (at as *mut u64).write_volatile(0) };
            let half = [at + (1 << 20), 1 << 20, 0, 0, 0, 0];
            check(syscall(nr::MUNMAP, half) == 0, "munmap");
        }
        print(b"checked\n");
        yield_now();
        return 0;
    }
    let pages = match mode {
        b"one" | b"first" => 1,
        _ => size / 4096,
    };
    for page in 0..pages {
        // SAFETY: inside the mapping.
        let w = unsafe { words.add(page * 512) };
        // SAFETY: as above.
        let v = unsafe { w.read_volatile() };
        check(v == page as u64 + 1, "page contents");
        if mode == b"write" || mode == b"first" {
            // SAFETY: as above.
            unsafe { w.write_volatile(v + 1) };
        }
    }
    print(b"checked\n");
    yield_now();
    0
}

rhizo_cells::entry!(main);
