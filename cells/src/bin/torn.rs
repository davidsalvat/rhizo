//! Memory calls of two threads on one range (spec `scheduling`, "Memory
//! mapped behind a cut unmapping"): one unmaps 8 MiB of small pages while
//! the other maps the same 8 MiB anew. Whichever comes first, none of the
//! new memory is there afterwards, or all of it. Goes on until the host ends
//! it, or prints `torn` and exits with 1.
//! `over`: one maps the 8 MiB anew over itself, maps and unmaps others, grows
//! its heap and changes permissions, while the other reads: it never meets a
//! hole, and new memory is all zero. Then the code that makes the call maps
//! the file it comes from over itself. With `code` only that, and the file
//! has no call: the thread runs only what comes after it.
//! `stale`: one maps a file over the same range again and again, and reads
//! the last page each time, as the other thread always does.
//! `files`: both read long parts of one file with one descriptor, and the
//! first also at offsets of its own, and writes the file anew.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use rhizo_cells::{arg, check, nr, print, spawn_thread, syscall, yield_now};

const MPROTECT: usize = if cfg!(target_arch = "x86_64") {
    10
} else {
    226
};

const LSEEK: usize = if cfg!(target_arch = "x86_64") { 8 } else { 62 };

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

/// `syscall` and `ret`.
#[cfg(target_arch = "aarch64")]
const CODE: [u8; 8] = [0x01, 0, 0, 0xd4, 0xc0, 0x03, 0x5f, 0xd6];
#[cfg(target_arch = "x86_64")]
const CODE: [u8; 3] = [0x0f, 0x05, 0xc3];

/// [`CODE`] with an instruction no program can run for the call.
#[cfg(target_arch = "aarch64")]
const AFTER: [u8; 8] = [0, 0, 0, 0, 0xc0, 0x03, 0x5f, 0xd6];
#[cfg(target_arch = "x86_64")]
const AFTER: [u8; 3] = [0x0f, 0x0b, 0xc3];

/// A new file that holds `bytes`.
fn file(path: &core::ffi::CStr, bytes: &[u8]) -> usize {
    let path = path.as_ptr() as usize;
    let fd = syscall(nr::OPENAT, [-100isize as usize, path, 0o102, 0o700, 0, 0]);
    check(fd >= 0, "open");
    let fd = fd as usize;
    let written = syscall(
        nr::WRITE,
        [fd, bytes.as_ptr() as usize, bytes.len(), 0, 0, 0],
    );
    check(written == bytes.len() as isize, "write");
    fd
}

/// Maps descriptor `fd`, whose file starts with [`CODE`] or [`AFTER`], at `at`, as code.
/// With `by`, the code mapped there makes the call.
fn map_code(at: usize, fd: usize, by: bool) {
    let args = [at, LEN, 5, 0x12, fd, 0];
    let r: isize;
    if !by {
        r = syscall(nr::MMAP, args);
    } else {
        // SAFETY: `CODE` is mapped at `at`: it makes the call, which leaves
        // the same code after the call, and returns; it takes registers as any call.
        #[cfg(target_arch = "aarch64")]
        unsafe {
            core::arch::asm!("blr {}", in(reg) at, in("x8") nr::MMAP,
                inlateout("x0") args[0] => r, in("x1") args[1], in("x2") args[2],
                in("x3") args[3], in("x4") args[4], in("x5") args[5], out("x30") _);
        }
        // SAFETY: as above.
        #[cfg(target_arch = "x86_64")]
        unsafe {
            core::arch::asm!("call {}", in(reg) at, inlateout("rax") nr::MMAP => r,
                in("rdi") args[0], in("rsi") args[1], in("rdx") args[2], in("r10") args[3],
                in("r8") args[4], in("r9") args[5], out("rcx") _, out("r11") _);
        }
    }
    check(r == at as isize, "code");
}

/// `over`.
fn over(at: usize) -> i32 {
    let brk = |to: usize| syscall(nr::BRK, [to, 0, 0, 0, 0, 0]) as usize;
    let heap = brk(0).next_multiple_of(4096);
    let fd = file(c"/code", &CODE);
    let code = map(0, LEN + PART, 0, 0).next_multiple_of(PART);
    map_code(code, fd, false);
    if arg(2).is_some() {
        let after = file(c"/after", &AFTER);
        loop {
            map_code(code, after, true);
            map_code(code, fd, false);
        }
    }
    loop {
        map_code(code, fd, true);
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

/// Reads the last page of `stale`, which holds a 2 whenever it is mapped.
fn last(at: usize) {
    // SAFETY: mapped and readable.
    let byte = unsafe { ((at + LAST) as *const u8).read_volatile() };
    check(byte == 2, "stale");
}

extern "C" fn last_reader(at: usize) -> usize {
    loop {
        last(at);
    }
}

/// The last page of `stale`, in a last part of eight.
const LAST: usize = PART + 7 * 4096;

/// `stale`. The call has a long part, in which it is cut, and a last one of
/// eight pages. Only the last of them is there before, and whichever CPU
/// goes on with the call holds its translation: both threads do nothing but
/// read it. Mapped again alone, it has the lowest free frame, which the call
/// frees and gives to a page before it: those hold a 3.
fn stale(at: usize, stack: usize) -> i32 {
    let fd = file(c"/pages", &[]);
    for i in (PART..=LAST).step_by(4096) {
        let byte = [if i == LAST { 2u8 } else { 3 }];
        let n = syscall(nr::PWRITE64, [fd, byte.as_ptr() as usize, 1, i, 0, 0]);
        check(n == 1, "pwrite");
    }
    let map_file = |from: usize| {
        let args = [at + from, LAST + 1 - from, 1, 0x12, fd, from];
        let r = syscall(nr::MMAP, args);
        check(r == (at + from) as isize, "mmap of the file");
        last(at);
    };
    for round in 0.. {
        map_file(0);
        if round == 0 {
            let other = spawn_thread(last_reader, at, stack, 0, &TID);
            check(other > 0, "clone");
        }
        let r = syscall(nr::MUNMAP, [at + PART, LAST - PART, 0, 0, 0, 0]);
        check(r == 0, "munmap");
        map_file(LAST);
    }
    0
}

/// Writes at `at` what the 4 KiB pages of the file of `files` hold from
/// number `from` on, or checks that it is there.
fn pages(at: usize, len: usize, from: u64, write: bool) {
    for i in (0..len).step_by(4096) {
        let (page, n) = ((at + i) as *mut u64, from + (i / 4096) as u64);
        // SAFETY: the calling thread's own buffer, mapped and aligned.
        unsafe {
            if write {
                page.write_volatile(n);
            }
            check(page.read_volatile() == n, "torn");
        }
    }
}

/// Reads up to half the file at the offset of descriptor `fd` to `at`: from
/// wherever the other thread left it, whole.
fn read_on(fd: usize, at: usize) {
    let n = syscall(nr::READ, [fd, at, LEN / 2, 0, 0, 0]);
    check(n >= 0, "read");
    if n == 0 {
        let start = syscall(LSEEK, [fd, 0, 0, 0, 0, 0]);
        check(start == 0, "lseek");
        return;
    }
    // SAFETY: the kernel wrote a page there at least.
    let first = unsafe { (at as *const u64).read_volatile() };
    pages(at, n as usize, first, false);
}

/// The descriptor both threads of `files` read from.
static SHARED: AtomicUsize = AtomicUsize::new(0);

extern "C" fn file_reader(at: usize) -> usize {
    loop {
        read_on(SHARED.load(Ordering::Relaxed), at);
    }
}

/// `files`, with room for half the file at `at`.
fn files(at: usize, stack: usize) -> i32 {
    let other = map(0, LEN / 2, 3, 0);
    let shared = file(c"/file", &[]);
    let own = syscall(
        nr::OPENAT,
        [-100isize as usize, c"/file".as_ptr() as usize, 2, 0, 0, 0],
    );
    check(own >= 0, "open");
    let own = own as usize;
    let write = || {
        check(syscall(LSEEK, [own, 0, 0, 0, 0, 0]) == 0, "lseek");
        for from in [0, LEN / 2] {
            pages(at, LEN / 2, (from / 4096) as u64, true);
            let n = syscall(nr::WRITE, [own, at, LEN / 2, 0, 0, 0]);
            check(n == (LEN / 2) as isize, "write");
        }
    };
    write();
    SHARED.store(shared, Ordering::Relaxed);
    check(
        spawn_thread(file_reader, other, stack, 0, &TID) > 0,
        "clone",
    );
    loop {
        for from in [0, LEN / 4] {
            let n = syscall(nr::PREAD64, [shared, at, LEN / 2, from, 0, 0]);
            check(n == (LEN / 2) as isize, "pread");
            pages(at, LEN / 2, (from / 4096) as u64, false);
            read_on(shared, at);
        }
        write();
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
    if arg(1) == Some(b"stale") {
        return stale(at, stack);
    }
    if arg(1) == Some(b"files") {
        map(at, LEN, 3, 0x10);
        return files(at, stack);
    }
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
