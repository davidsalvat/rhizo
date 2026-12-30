//! Prints `ready` and sleeps; once woken, does what each argument says, in
//! order, prints `done` and sleeps again; woken once more, it exits with 0.
//!
//! - `refused:N`: asks for N KiB with `mmap` and with `brk`, 5 times each,
//!   which must be refused;
//! - `given:N`: takes N KiB with `mmap`, writes every page and gives them back;
//! - `keeps:N`: the same, and keeps them;
//! - `pages:N`: takes and writes N KiB a page at a time, and keeps them;
//! - `grows:N`: with `brk` in one request, written and kept;
//! - `file:N`: writes a file of N KiB, and maps and writes a private copy;
//! - `pipe:N`: writes N KiB into a pipe that nobody reads;
//! - `again`: writes every page of the first `before:N` again;
//! - `before:N`: as `keeps`, done before `ready`;
//! - `over:N`: asks for N KiB with `MAP_FIXED` over its own page, which must be
//!   refused and leave the page as it was;
//! - `wake`: prints `more` and sleeps until woken.
//!
//! Never run on Linux.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, nr, number, print, sleep_ns, syscall};

const ENOMEM: isize = -12;
const PAGE: usize = 4096;
const FIXED: usize = 0x10;

fn map(at: usize, len: usize, flags: usize, fd: usize) -> isize {
    syscall(nr::MMAP, [at, len, 3, 0x02 | flags, fd, 0])
}

fn anonymous(at: usize, len: usize, flags: usize) -> isize {
    map(at, len, 0x20 | flags, usize::MAX)
}

fn touch(at: usize, len: usize) {
    for page in (at..at + len).step_by(PAGE) {
        // SAFETY: `at..at + len` is writable memory of this cell.
        unsafe { (page as *mut usize).write_volatile(page) };
    }
}

fn takes(len: usize) -> usize {
    let at = anonymous(0, len, 0);
    check(at > 0, "mmap");
    touch(at as usize, len);
    at as usize
}

fn brk(end: usize) -> usize {
    syscall(nr::BRK, [end, 0, 0, 0, 0, 0]) as usize
}

fn refused(len: usize) {
    for _ in 0..5 {
        check(anonymous(0, len, 0) == ENOMEM, "mmap is refused");
        let end = brk(0);
        check(brk(end + len) == end, "brk is refused");
    }
}

fn over(len: usize) {
    let at = takes(PAGE);
    check(anonymous(at, len, FIXED) == ENOMEM, "refused over a page");
    // SAFETY: `at` is a page this cell mapped.
    let word = unsafe { (at as *const usize).read_volatile() };
    check(word == at, "the page is as it was");
}

/// Writes `len` bytes to `fd`, a page at a time.
fn write(fd: usize, len: usize) {
    static CHUNK: [u8; PAGE] = [7; PAGE];
    for _ in 0..len / PAGE {
        let n = syscall(nr::WRITE, [fd, CHUNK.as_ptr() as usize, PAGE, 0, 0, 0]);
        check(n == PAGE as isize, "write");
    }
}

fn file(len: usize) {
    let path = c"/asks".as_ptr() as usize;
    let fd = syscall(nr::OPENAT, [-100isize as usize, path, 0o102, 0o600, 0, 0]);
    check(fd >= 0, "open");
    write(fd as usize, len);
    let at = map(0, len, 0, fd as usize);
    check(at > 0, "mmap of the file");
    touch(at as usize, len);
}

fn pipe(len: usize) {
    let mut ends = [0i32; 2];
    let r = syscall(nr::PIPE2, [ends.as_mut_ptr() as usize, 0, 0, 0, 0, 0]);
    check(r == 0, "pipe2");
    write(ends[1] as usize, len);
}

fn sleep(says: &[u8]) {
    print(says);
    sleep_ns(3_600_000_000_000);
}

fn main() -> i32 {
    let mut first = (0, 0);
    let mut slept = false;
    for n in 1.. {
        let Some(what) = arg(n) else { break };
        let colon = what.iter().position(|&b| b == b':').unwrap_or(what.len());
        let (what, len) = what.split_at(colon);
        let len = number(len.get(1..).unwrap_or(b"")) << 10;
        if what == b"before" {
            first = (takes(len), len);
            continue;
        }
        if !slept {
            sleep(b"ready\n");
            slept = true;
        }
        match what {
            b"refused" => refused(len),
            b"given" => {
                let at = takes(len);
                check(syscall(nr::MUNMAP, [at, len, 0, 0, 0, 0]) == 0, "munmap");
            }
            b"keeps" => drop(takes(len)),
            b"pages" => (0..len / PAGE).for_each(|_| _ = takes(PAGE)),
            b"grows" => {
                let end = brk(0);
                check(brk(end + len) == end + len, "brk");
                touch(end.next_multiple_of(PAGE), len - PAGE);
            }
            b"file" => file(len),
            b"pipe" => pipe(len),
            b"again" => touch(first.0, first.1),
            b"over" => over(len),
            b"wake" => sleep(b"more\n"),
            _ => check(false, "what"),
        }
    }
    sleep(b"done\n");
    0
}

rhizo_cells::entry!(main);
