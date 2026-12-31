//! One system call over 8 MiB, of the kind its argument names (change
//! `bound-long-calls`; `getrandom`: 32 MiB, `writev`: 1,024 entries). Makes
//! it three times, each on memory or a file made in short calls, and prints
//! `<kind> <first> <shortest>`, in nanoseconds.
//! `fill <bytes> <n>` makes `n` calls of `getrandom` instead and prints how
//! long the shortest took; `copied` one, to be copied in the middle.
//! `print <bytes> <n>` makes `n` calls of `writev` to the console, each of
//! 1,024 times one buffer. `pending <MiB>` maps that much in small pages,
//! prints, sleeps, unmaps 32 of them one by one and then all but the last
//! 2 MiB, and prints how long the shortest of the 32 calls took.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, now_ns, nr, print, sleep_ns, syscall};

#[cfg(target_arch = "aarch64")]
mod call {
    pub const MPROTECT: usize = 226;
    pub const FTRUNCATE: usize = 46;
    pub const UNLINKAT: usize = 35;
    pub const WRITEV: usize = 66;
}
#[cfg(target_arch = "x86_64")]
mod call {
    pub const MPROTECT: usize = 10;
    pub const FTRUNCATE: usize = 77;
    pub const UNLINKAT: usize = 263;
    pub const WRITEV: usize = 20;
}

const LEN: usize = 8 << 20;
/// What the calls around the timed one take at a time: half a large page,
/// so that they map small ones.
const STEP: usize = 1 << 20;
const READ_WRITE: usize = 3;
const PRIVATE: usize = 2;
const FIXED: usize = 0x10;
const ANONYMOUS: usize = 0x20;
const AT_FDCWD: usize = -100isize as usize;
const PATH: &core::ffi::CStr = c"/long";

/// A call that works.
fn ok(nr: usize, a: [usize; 6]) -> usize {
    let r = syscall(nr, a);
    check(r >= 0, "a call failed");
    r as usize
}

fn map(at: usize, len: usize, prot: usize, flags: usize) -> usize {
    ok(
        nr::MMAP,
        [at, len, prot, PRIVATE | ANONYMOUS | flags, usize::MAX, 0],
    )
}

/// `f` of each step of the length.
fn steps(f: impl Fn(usize)) {
    (0..LEN).step_by(STEP).for_each(f);
}

/// 8 MiB of small pages.
fn small_pages() -> usize {
    let at = map(0, LEN, 0, 0);
    steps(|i| {
        map(at + i, STEP, READ_WRITE, FIXED);
    });
    at
}

/// Large pages go whole: part of one cannot be unmapped.
fn unmap_whole(at: usize) {
    ok(nr::MUNMAP, [at, LEN, 0, 0, 0, 0]);
}

fn unmap(at: usize) {
    steps(|i| {
        ok(nr::MUNMAP, [at + i, STEP, 0, 0, 0, 0]);
    });
}

fn open() -> usize {
    let path = PATH.as_ptr() as usize;
    ok(nr::OPENAT, [AT_FDCWD, path, 0o102, 0o600, 0, 0])
}

/// The file with its 8 MiB, from `buf`.
fn full(buf: usize) -> usize {
    let fd = open();
    steps(|i| {
        ok(nr::PWRITE64, [fd, buf + i, STEP, i, 0, 0]);
    });
    fd
}

fn gone(fd: usize) {
    steps(|i| {
        ok(call::FTRUNCATE, [fd, LEN - STEP - i, 0, 0, 0, 0]);
    });
    ok(nr::CLOSE, [fd, 0, 0, 0, 0, 0]);
    ok(
        call::UNLINKAT,
        [AT_FDCWD, PATH.as_ptr() as usize, 0, 0, 0, 0],
    );
}

/// Makes the call `nr`; returns its result and how long it took.
fn timed(nr: usize, a: [usize; 6]) -> (usize, u64) {
    let t0 = now_ns();
    let r = syscall(nr, a);
    let ns = now_ns() - t0;
    check(r >= 0, "the long call failed");
    (r as usize, ns)
}

fn once(kind: &[u8]) -> u64 {
    match kind {
        b"getrandom" => {
            // Two in a row, of twice the length: a call lasts well over the
            // time slice, and nothing gives the CPU up between them.
            let at = map(0, 4 * LEN, READ_WRITE, 0);
            let (n, ns) = timed(nr::GETRANDOM, [at, 4 * LEN, 0, 0, 0, 0]);
            check(n == 4 * LEN, "all of it");
            let (n, again) = timed(nr::GETRANDOM, [at, 4 * LEN, 0, 0, 0, 0]);
            check(n == 4 * LEN, "all of it again");
            ok(nr::MUNMAP, [at, 4 * LEN, 0, 0, 0, 0]);
            ns.min(again)
        }
        b"mmap" => {
            let (at, ns) = timed(
                nr::MMAP,
                [0, LEN, READ_WRITE, PRIVATE | ANONYMOUS, usize::MAX, 0],
            );
            unmap_whole(at);
            ns
        }
        b"mprotect-reserved" => {
            let at = map(0, LEN, 0, 0);
            let (_, ns) = timed(call::MPROTECT, [at, LEN, READ_WRITE, 0, 0, 0]);
            unmap_whole(at);
            ns
        }
        b"mprotect-large" => {
            let at = map(0, LEN, READ_WRITE, 0);
            let (_, ns) = timed(call::MPROTECT, [at, LEN, 1, 0, 0, 0]);
            unmap_whole(at);
            ns
        }
        b"mprotect-small" => {
            let at = small_pages();
            let (_, ns) = timed(call::MPROTECT, [at, LEN, 1, 0, 0, 0]);
            unmap(at);
            ns
        }
        b"munmap-large" => {
            let at = map(0, LEN, READ_WRITE, 0);
            timed(nr::MUNMAP, [at, LEN, 0, 0, 0, 0]).1
        }
        b"munmap-small" => timed(nr::MUNMAP, [small_pages(), LEN, 0, 0, 0, 0]).1,
        _ => file(kind),
    }
}

/// The calls on files.
fn file(kind: &[u8]) -> u64 {
    let buf = small_pages();
    let map_file = |fd| timed(nr::MMAP, [0, LEN, 1, PRIVATE, fd, 0]);
    let ns = match kind {
        b"write-new" => {
            let fd = open();
            let (n, ns) = timed(nr::PWRITE64, [fd, buf, LEN, 0, 0, 0]);
            check(n == LEN, "all of it");
            gone(fd);
            ns
        }
        b"write-over" | b"read" => {
            let fd = full(buf);
            let nr = if kind == b"read" {
                nr::PREAD64
            } else {
                nr::PWRITE64
            };
            let (n, ns) = timed(nr, [fd, buf, LEN, 0, 0, 0]);
            check(n == LEN, "all of it");
            gone(fd);
            ns
        }
        b"mmap-file" | b"mmap-file-again" => {
            let fd = full(buf);
            let (at, mut ns) = map_file(fd);
            if kind == b"mmap-file-again" {
                let (again, second) = map_file(fd);
                ns = second;
                unmap(again);
            }
            unmap(at);
            gone(fd);
            ns
        }
        b"ftruncate" => {
            let fd = full(buf);
            let (_, ns) = timed(call::FTRUNCATE, [fd, 0, 0, 0, 0, 0]);
            gone(fd);
            ns
        }
        b"close" => {
            let fd = full(buf);
            ok(
                call::UNLINKAT,
                [AT_FDCWD, PATH.as_ptr() as usize, 0, 0, 0, 0],
            );
            timed(nr::CLOSE, [fd, 0, 0, 0, 0, 0]).1
        }
        // 1,024 entries of one byte.
        b"writev" => {
            let fd = open();
            let entries = [[buf, 1usize]; 1024];
            let (n, ns) = timed(call::WRITEV, [fd, entries.as_ptr() as usize, 1024, 0, 0, 0]);
            check(n == 1024, "all of it");
            gone(fd);
            ns
        }
        _ => {
            check(false, "no such kind");
            0
        }
    };
    unmap(buf);
    ns
}

fn number(mut n: u64) {
    let mut digits = [0u8; 21];
    let mut i = digits.len();
    loop {
        i -= 1;
        digits[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    i -= 1;
    digits[i] = b' ';
    print(&digits[i..]);
}

/// The number in argument `i`.
fn count(i: usize) -> usize {
    let digits = arg(i).unwrap_or_default().iter();
    digits.fold(0, |n, d| n * 10 + usize::from(d - b'0'))
}

/// Calls one after another, and nothing between them.
fn fill(len: usize, n: usize) {
    let at = map(0, len, READ_WRITE, 0);
    let calls = (0..n).map(|_| timed(nr::GETRANDOM, [at, len, 0, 0, 0, 0]).1);
    number(calls.min().unwrap_or(0));
    print(b"\n");
}

/// Prints where its buffer of 16 MiB is, fills it with one call, and prints
/// the first word of each 16 KiB, a line each.
fn copied() {
    const PIECE: usize = 16 << 10;
    let at = map(0, 2 * LEN, READ_WRITE, 0);
    number(at as u64);
    print(b"\n");
    let (n, _) = timed(nr::GETRANDOM, [at, 2 * LEN, 0, 0, 0, 0]);
    check(n == 2 * LEN, "all of it");
    for i in (0..2 * LEN).step_by(PIECE) {
        // SAFETY: an aligned word of the buffer, mapped above for good.
        number(unsafe { ((at + i) as *const u64).read_volatile() });
        print(b"\n");
    }
}

/// `print`.
fn print_long(len: usize, n: usize) {
    let buf = map(0, len / 1024, READ_WRITE, 0);
    let entries = [[buf, len / 1024]; 1024];
    for _ in 0..n {
        let (r, _) = timed(call::WRITEV, [1, entries.as_ptr() as usize, 1024, 0, 0, 0]);
        check(r == len / 1024 * 1024, "all of it");
    }
}

/// `pending`.
fn pending(len: usize) {
    const PAGE: usize = 4096;
    let at = map(0, len + 2 * STEP, 0, 0).next_multiple_of(2 * STEP);
    for i in (0..len).step_by(STEP) {
        map(at + i, STEP, READ_WRITE, FIXED);
    }
    for i in (0..len).step_by(PAGE) {
        // SAFETY: mapped above, and nothing else is there.
        unsafe { ((at + i) as *mut u8).write_volatile(1) };
    }
    print(b"mapped\n");
    sleep_ns(200_000_000);
    let calls = (0..32).map(|i| timed(nr::MUNMAP, [at + i * PAGE, PAGE, 0, 0, 0, 0]).1);
    number(calls.min().unwrap_or(0));
    print(b"\n");
    ok(nr::MUNMAP, [at, len - 2 * STEP, 0, 0, 0, 0]);
    print(b"unmapped\n");
    sleep_ns(u64::MAX / 2);
}

/// Writes a program with a segment of `len` bytes and permissions `prot`,
/// and becomes it: it exits at once with 0.
fn execs(len: usize, prot: u32) {
    static mut PAGES: [u8; 1 << 20] = [7; 1 << 20];
    let fd = ok(
        nr::OPENAT,
        [AT_FDCWD, PATH.as_ptr() as usize, 0o102, 0o700, 0, 0],
    );
    let mut head = [0u8; 4096];
    head[..8].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1, 0]);
    head[16..24].copy_from_slice(&[2, 0, 62, 0, 1, 0, 0, 0]);
    head[24..32].copy_from_slice(&0x400800u64.to_le_bytes());
    head[32..40].copy_from_slice(&64u64.to_le_bytes());
    head[52..58].copy_from_slice(&[64, 0, 56, 0, 2, 0]);
    let mut segment = |at: usize, flags: u32, from: u64, to: u64, len: u64| {
        head[at..at + 4].copy_from_slice(&1u32.to_le_bytes());
        head[at + 4..at + 8].copy_from_slice(&flags.to_le_bytes());
        for (i, v) in [from, to, to, len, len, 4096].iter().enumerate() {
            head[at + 8 + 8 * i..at + 16 + 8 * i].copy_from_slice(&v.to_le_bytes());
        }
    };
    segment(64, 5, 0, 0x400000, 4096);
    segment(120, prot, 4096, 0x1000_0000, len as u64);
    head[0x800..0x809].copy_from_slice(&[0xb8, 231, 0, 0, 0, 0x31, 0xff, 0x0f, 0x05]);
    ok(nr::WRITE, [fd, head.as_ptr() as usize, 4096, 0, 0, 0]);
    let from = (&raw const PAGES) as usize;
    for _ in (0..len).step_by(1 << 20) {
        ok(nr::WRITE, [fd, from, 1 << 20, 0, 0, 0]);
    }
    ok(nr::CLOSE, [fd, 0, 0, 0, 0, 0]);
    let argv = [PATH.as_ptr() as usize, 0];
    print(b"ready\n");
    syscall(
        59,
        [
            PATH.as_ptr() as usize,
            argv.as_ptr() as usize,
            (&raw const argv[1]) as usize,
            0,
            0,
            0,
        ],
    );
    check(false, "exec");
}

fn main() -> i32 {
    let kind = arg(1).unwrap_or_default();
    if kind == b"print" {
        print_long(count(2), count(3));
        return 0;
    }
    if kind == b"execs" {
        execs(count(2) << 20, count(3) as u32);
    }
    if kind == b"pending" {
        pending(count(2) << 20);
        return 0;
    }
    if kind == b"copied" {
        copied();
        return 0;
    }
    if kind == b"fill" {
        fill(count(2), count(3));
        return 0;
    }
    let first = once(kind);
    let shortest = once(kind).min(once(kind));
    print(kind);
    number(first);
    number(shortest);
    print(b"\n");
    0
}

rhizo_cells::entry!(main);
