//! Hostile after a fork: prints `ready` and yields (the host forks it
//! there, so its read-only pages are shared), then makes its page of
//! constants writable with `mprotect`, writes its identifier there, yields,
//! and checks it still reads its own identifier, not another copy's: the
//! write went to a private page (spec `isolation`). Prints `own ok`. With
//! `same` it fills 8 MiB, prints `filled`, and asks three times for the
//! permissions the first whole 2 MiB already have, a yield before each: for
//! none of it, then for all of it twice, printing `short` where there was no
//! memory and `ok` where there was; then it reads back every page and prints
//! `checked`.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, nr, print, syscall, yield_now};

#[cfg(target_arch = "aarch64")]
const MPROTECT: usize = 226;
#[cfg(target_arch = "x86_64")]
const MPROTECT: usize = 10;

/// A page of constants of its own (read-only, shared after a fork).
#[repr(C, align(4096))]
struct Page([u64; 512]);

static CONSTANTS: Page = Page([7; 512]);

const ENOMEM: isize = -12;

fn same() -> i32 {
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
    let at = (p as usize).next_multiple_of(2 << 20);
    for len in [0, 2 << 20, 2 << 20] {
        match syscall(MPROTECT, [at, len, 3, 0, 0, 0]) {
            0 => print(b"ok\n"),
            ENOMEM => print(b"short\n"),
            _ => check(false, "mprotect"),
        };
        yield_now();
    }
    for page in 0..SIZE / 4096 {
        // SAFETY: inside the mapping.
        let v = unsafe { words.add(page * 512).read_volatile() };
        check(v == page as u64 + 1, "page contents");
    }
    print(b"checked\n");
    0
}

fn main() -> i32 {
    if arg(1) == Some(b"same") {
        return same();
    }
    let page = core::ptr::addr_of!(CONSTANTS) as *mut u64;
    print(b"ready\n");
    yield_now();
    check(
        syscall(MPROTECT, [page as usize, 4096, 3, 0, 0, 0]) == 0,
        "mprotect",
    );
    let me = syscall(nr::GETPID, [0; 6]) as u64;
    // SAFETY: the page is writable now (above); volatile accesses, so the
    // compiler assumes nothing about the constant's value.
    unsafe { page.write_volatile(me) };
    for _ in 0..3 {
        yield_now();
    }
    // SAFETY: as above.
    let (mine, next) = unsafe { (page.read_volatile(), page.add(1).read_volatile()) };
    check(mine == me, "another copy's write");
    check(next == 7, "constants intact");
    print(b"own ok\n");
    0
}

rhizo_cells::entry!(main);
