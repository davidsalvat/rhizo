//! What a copy of a cell can tell (design D22 of `add-cell-hierarchy`):
//!
//! - no argument: marks a page `MADV_WIPEONFORK` and writes 1 in it, reads
//!   its copy generation (`/run/rhizo/generation`) and `getpid`, prints
//!   `ready` and sleeps 20 ms (where a host forks it, freezes it or
//!   suspends it); then prints `page P generation G0 G1 pid same|changed`:
//!   the word in the page, the generation before and after, and whether
//!   `getpid` changed;
//! - `wait`: prints `start` and sleeps 20 ms first (where a host freezes
//!   it, so that its copies read the generation only once they are
//!   copies), then as without argument;
//! - `connect PORT ADDR`: connects to ADDR:PORT through the network card,
//!   prints `connected` and sleeps 10 s (where a host freezes it).
//! - `rounds K [wipe]`: maps 4 MiB and writes every 4 KiB page, prints
//!   `filled` and yields (where a host saves it with tracking and resumes
//!   it); then, three times, writes the first `K` pages of the first
//!   2 MiB again, prints `round` and yields (where a host suspends it,
//!   saves it with tracking and resumes it). With `wipe`, marking part of
//!   the clean 2 MiB page is refused (`EINVAL`) first, and the first round
//!   marks the last 4 KiB page of the first 2 MiB `MADV_WIPEONFORK` after
//!   its first write, and no round writes it. Then it reads back every
//!   page but that one and exits (change `smaller-diffs`, design D1).
//! - `two` (or `twomany`): maps 8 MiB, writes every 4 KiB page, prints
//!   `filled` and yields (where a host saves it with tracking and resumes
//!   it); then two threads write 8 (or 40) pages each of the first 2 MiB,
//!   interleaved and starting together, every page is read back,
//!   `checked` printed, and it yields and exits (change `smaller-diffs`,
//!   design D1).
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use rhizo_cells::{
    arg, check, join, loopback, nr, number, print, sleep_ns, spawn_thread, syscall, tcp_socket,
    yield_now,
};

const MADV_WIPEONFORK: usize = 18;

/// The cell's copy generation (`u64::MAX` where there is none, as on Linux).
fn generation() -> u64 {
    let path = b"/run/rhizo/generation\0";
    let fd = syscall(
        nr::OPENAT,
        [-100isize as usize, path.as_ptr() as usize, 0, 0, 0, 0],
    );
    if fd < 0 {
        return u64::MAX;
    }
    let mut word = [0u8; 8];
    let n = syscall(
        nr::READ,
        [fd as usize, word.as_mut_ptr() as usize, 8, 0, 0, 0],
    );
    check(n == 8, "read the generation");
    syscall(nr::CLOSE, [fd as usize, 0, 0, 0, 0, 0]);
    u64::from_le_bytes(word)
}

/// Prints `n` in decimal.
fn print_number(mut n: u64) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    print(&digits[at..]);
}

fn wipe() -> i32 {
    let page = syscall(nr::MMAP, [0, 4096, 3, 0x22, usize::MAX, 0]);
    check(page > 0, "mmap");
    let r = syscall(nr::MADVISE, [page as usize, 4096, MADV_WIPEONFORK, 0, 0, 0]);
    check(r == 0, "madvise");
    let word = page as *mut u64;
    // SAFETY: `word` is the start of the page just mapped, writable.
    unsafe { word.write_volatile(1) };
    let (before, pid) = (generation(), syscall(nr::GETPID, [0; 6]));
    print(b"ready\n");
    sleep_ns(20_000_000);
    // SAFETY: as above.
    let value = unsafe { word.read_volatile() };
    print(b"page ");
    print_number(value);
    print(b" generation ");
    print_number(before);
    print(b" ");
    print_number(generation());
    let same = syscall(nr::GETPID, [0; 6]) == pid;
    print(if same {
        b" pid same\n"
    } else {
        b" pid changed\n"
    });
    0
}

fn connect(port: u16, ip: [u8; 4]) -> i32 {
    let c = tcp_socket(0);
    check(c >= 0, "socket");
    let mut addr = loopback(port);
    addr[4..8].copy_from_slice(&ip);
    let r = syscall(
        nr::CONNECT,
        [c as usize, addr.as_ptr() as usize, 16, 0, 0, 0],
    );
    check(r == 0, "connect");
    print(b"connected\n");
    sleep_ns(10_000_000_000);
    0
}

/// Mode `rounds`: `k` pages a round, with `wipe` or not.
fn rounds(k: usize, wipe: bool) -> i32 {
    const SIZE: usize = 4 << 20;
    const ROUNDS: u64 = 3;
    const MARKED: usize = 511;
    let p = syscall(nr::MMAP, [0, SIZE, 3, 0x22, usize::MAX, 0]);
    check(p > 0, "mmap");
    let words = p as *mut u64;
    let at = |page: usize| words.wrapping_add(page * 512);
    for page in 0..SIZE / 4096 {
        // SAFETY: inside the mapping.
        unsafe { at(page).write_volatile(page as u64 + 1) };
    }
    print(b"filled\n");
    yield_now();
    let written = |page: usize| page < k && !(wipe && page == MARKED);
    let advice = [p as usize + MARKED * 4096, 4096, MADV_WIPEONFORK, 0, 0, 0];
    if wipe {
        // Still one clean 2 MiB page: no part of it may be marked.
        check(
            syscall(nr::MADVISE, advice) == -22,
            "madvise of a whole page",
        );
    }
    for round in 1..=ROUNDS {
        for page in (0..512).filter(|&p| written(p)) {
            // SAFETY: as above.
            unsafe { at(page).write_volatile(page as u64 + 1 + round) };
            if wipe && round == 1 && page == 0 {
                // The first write split the page: part of it may be marked.
                check(syscall(nr::MADVISE, advice) == 0, "madvise");
            }
        }
        print(b"round\n");
        yield_now();
    }
    for page in (0..SIZE / 4096).filter(|&p| !(wipe && p == MARKED)) {
        // SAFETY: as above.
        let v = unsafe { at(page).read_volatile() };
        check(
            v == page as u64 + 1 + written(page) as u64 * ROUNDS,
            "page contents",
        );
    }
    0
}

/// The second thread's stack of mode `two`.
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

/// Mode `two` (`n` 8) or `twomany` (40).
fn two(n: usize) -> i32 {
    const SIZE: usize = 8 << 20;
    let p = syscall(nr::MMAP, [0, SIZE, 3, 0x22, usize::MAX, 0]);
    check(p > 0, "mmap");
    let words = p as *mut u64;
    for page in 0..SIZE / 4096 {
        // SAFETY: inside the mapping.
        unsafe { words.add(page * 512).write_volatile(page as u64 + 1) };
    }
    print(b"filled\n");
    yield_now();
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
    for page in 0..SIZE / 4096 {
        // SAFETY: inside the mapping.
        let v = unsafe { words.add(page * 512).read_volatile() };
        check(
            v == page as u64 + 1 + (page < 2 * n) as u64,
            "page contents",
        );
    }
    print(b"checked\n");
    yield_now();
    0
}

fn main() -> i32 {
    match arg(1) {
        Some(b"connect") => {
            let mut ip = [0u8; 4];
            let text = arg(3).unwrap_or(b"");
            for (o, part) in ip.iter_mut().zip(text.split(|&b| b == b'.')) {
                *o = number(part) as u8;
            }
            connect(arg(2).map_or(0, number) as u16, ip)
        }
        Some(b"two") => two(8),
        Some(b"twomany") => two(40),
        Some(b"rounds") => rounds(arg(2).map_or(0, number), arg(3) == Some(b"wipe")),
        Some(b"wait") => {
            print(b"start\n");
            sleep_ns(20_000_000);
            wipe()
        }
        _ => wipe(),
    }
}

rhizo_cells::entry!(main);
