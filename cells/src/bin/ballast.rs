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
//! half of each, then prints `checked`, yields, and exits. With `beat` as
//! argument 1 it maps, writes and unmaps a page every 200 ms, for ever;
//! with `churn`, argument 2 MiB (default 8) every 50 ms, for ever (design
//! D3 of `report-what-stays-free`). With `more` as argument 3, once it
//! has read its pages back it asks for 1 MiB and prints `refused` if it
//! gets `ENOMEM` (change `finite-default-limits`). With `some` it waits
//! until `/go` is there, writes its first argument 3 MiB again, prints
//! `wrote` and sleeps an hour.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, nr, print, sleep_ns, syscall, yield_now};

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

/// The number `digits` spell.
fn number(digits: &[u8]) -> usize {
    digits.iter().fold(0, |n, &d| n * 10 + (d - b'0') as usize)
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
    let mib = arg(2).map_or(8, number);
    let size = mib << 20;
    if arg(1) == Some(b"churn") {
        // Memory taken and given back again and again, a busy cell's.
        loop {
            let p = syscall(nr::MMAP, [0, size, 3, 0x22, usize::MAX, 0]);
            check(p > 0, "mmap");
            for page in 0..size / 4096 {
                // SAFETY: inside the mapping.
                unsafe { (p as *mut u64).add(page * 512).write_volatile(1) };
            }
            check(
                syscall(nr::MUNMAP, [p as usize, size, 0, 0, 0, 0]) == 0,
                "munmap",
            );
            sleep_ns(50_000_000);
        }
    }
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
    if mode == b"some" {
        until_there(b"/go\0");
        for page in 0..arg(3).map_or(0, number) * 256 {
            // SAFETY: inside the mapping.
            unsafe { words.add(page * 512).write_volatile(0) };
        }
        print(b"wrote\n");
        sleep_ns(3_600_000_000_000);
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
    if arg(3) == Some(b"more") {
        let more = [0, 1 << 20, 3, 0x22, usize::MAX, 0];
        if syscall(nr::MMAP, more) == -12 {
            print(b"refused\n");
        }
    }
    yield_now();
    0
}

rhizo_cells::entry!(main);
