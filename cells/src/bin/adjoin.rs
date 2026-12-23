//! Touches one page, prints `ready` and yields: the host forks it there.
//! Each copy then reads that page, maps another right after it (both below
//! one last-level page table, shared until then), yields, writes its
//! identifier there, yields, and checks it still reads its own (spec
//! `isolation`): a CPU that kept walking the table the copies shared would
//! find no page there, or the other copy's.
#![no_std]
#![no_main]

use rhizo_cells::{check, nr, print, syscall, yield_now};

const PAGE: usize = 4096;

fn main() -> i32 {
    let p = syscall(nr::MMAP, [0, 4 * PAGE, 3, 0x22, usize::MAX, 0]);
    check(p > 0, "mmap");
    let (first, next) = (p as usize, p as usize + PAGE);
    check(
        syscall(nr::MUNMAP, [next, 3 * PAGE, 0, 0, 0, 0]) == 0,
        "munmap",
    );
    // SAFETY: `first` is mapped, and only this thread uses it.
    unsafe { (first as *mut u64).write_volatile(7) };
    print(b"ready\n");
    yield_now();

    // SAFETY: as above.
    check(
        unsafe { (first as *const u64).read_volatile() } == 7,
        "kept",
    );
    // MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED
    let got = syscall(nr::MMAP, [next, PAGE, 3, 0x32, usize::MAX, 0]);
    check(got == next as isize, "mmap next to it");
    yield_now();
    let me = syscall(nr::GETPID, [0; 6]) as u64;
    // SAFETY: `next` was just mapped, and only this thread uses it.
    unsafe { (next as *mut u64).write_volatile(me) };
    yield_now();
    // SAFETY: as above.
    let own = unsafe { (next as *const u64).read_volatile() };
    check(own == me, "another cell's page");
    print(b"own ok\n");
    0
}

rhizo_cells::entry!(main);
