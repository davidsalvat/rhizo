//! One system call over 8 MiB, of the kind its argument names (change
//! `bound-long-calls`; `getrandom`: 16 MiB, `writev`: 1,024 entries). Makes
//! it three times, each on memory or a file made in short calls, and prints
//! `<kind> <first> <shortest>`, in nanoseconds.
//! `under-a-slice` prints how long 100 shorter calls took.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, now_ns, nr, print, syscall};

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
            let at = map(0, 2 * LEN, READ_WRITE, 0);
            let (n, ns) = timed(nr::GETRANDOM, [at, 2 * LEN, 0, 0, 0, 0]);
            check(n == 2 * LEN, "all of it");
            let (n, again) = timed(nr::GETRANDOM, [at, 2 * LEN, 0, 0, 0, 0]);
            check(n == 2 * LEN, "all of it again");
            ok(nr::MUNMAP, [at, 2 * LEN, 0, 0, 0, 0]);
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

/// 100 calls one after another, each long but under a time slice: returns
/// how long they all took.
fn under_a_slice() -> u64 {
    let at = map(0, 2 * LEN, READ_WRITE, 0);
    let fill = |len| timed(nr::GETRANDOM, [at, len, 0, 0, 0, 0]).1;
    let mut len = 16 << 10;
    while len < 2 * LEN && fill(len) < 4_000_000 {
        len *= 2;
    }
    let t0 = now_ns();
    for _ in 0..100 {
        fill(len);
    }
    now_ns() - t0
}

fn main() -> i32 {
    let kind = arg(1).unwrap_or_default();
    for (name, len) in [
        (&b"in-1"[..], 1usize),
        (b"in-2", 2),
        (b"in-8", 8),
        (b"in-1024", 1024),
    ] {
        if kind == name {
            // 16 MiB in calls of `len` pieces: the total, four times.
            let at = map(0, 2 * LEN, READ_WRITE, 0);
            for _ in 0..4 {
                let t0 = now_ns();
                let mut off = 0;
                while off < 2 * LEN {
                    timed(nr::GETRANDOM, [at + off, len << 14, 0, 0, 0, 0]);
                    off += len << 14;
                }
                number(now_ns() - t0);
                print(b" ");
            }
            return 0;
        }
    }
    if kind == b"under-a-slice" {
        number(under_a_slice());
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
