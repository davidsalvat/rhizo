//! A 2 MiB page marked to be wiped in part (change
//! `wiped-parts-stay-split`). Maps one, writes its number in every 4 KiB
//! part, prints `filled` and yields: there the host makes something else
//! share the page, so that the next write splits it. Then, as argument 1
//! says:
//! - `mark` (the default): writes part 0 and marks it `MADV_WIPEONFORK`;
//! - `late`: writes parts enough for the page to be mapped whole again,
//!   prints `filled` and yields once more, then does as `mark`;
//! - `keep`: writes part 0, marks the page and unmarks all but part 0;
//! - `refill`: writes part 0, marks the page, and maps its last
//!   four parts anew, which takes the mark off them.
//!
//! It writes parts enough for the page to be mapped whole again, prints
//! `marked` and yields, for the host to copy or suspend it. Then it checks
//! the others, prints `held` if that one still holds what it
//! wrote or `wiped` if it reads zero, and exits.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, nr, print, syscall, yield_now};

#[cfg(target_arch = "aarch64")]
const MADVISE: usize = 233;
#[cfg(target_arch = "x86_64")]
const MADVISE: usize = 28;
const WIPEONFORK: usize = 18;
const KEEPONFORK: usize = 19;
const PAGE: usize = 4096;
const PARTS: usize = 512;
/// Parts written by a round: more than the kernel copies one by one,
/// each in a group of its own (32 KiB, design D2 of `cow-groups`), as a
/// write copies its whole group.
const WRITTEN: usize = 16;
const GROUP: usize = 8;

fn main() -> i32 {
    // Twice the size, for a 2 MiB page on 2 MiB wherever it lies.
    let map = syscall(nr::MMAP, [0, 2 * PARTS * PAGE, 3, 0x22, usize::MAX, 0]);
    check(map > 0, "mmap");
    let at = (map as usize).next_multiple_of(PARTS * PAGE);
    let part = |i: usize| (at + i * PAGE) as *mut u64;
    // SAFETY: a part of the mapping, writable.
    let write = |i: usize| unsafe { part(i).write_volatile(i as u64 + 1) };
    let advise = |first: usize, count: usize, advice: usize| {
        let args = [at + first * PAGE, count * PAGE, advice, 0, 0, 0];
        check(syscall(MADVISE, args) == 0, "madvise");
    };
    (0..PARTS).for_each(write);
    print(b"filled\n");
    yield_now();
    let mode = arg(1).unwrap_or(b"mark");
    if mode == b"late" {
        (0..WRITTEN).map(|k| k * GROUP).for_each(write);
        print(b"filled\n");
        yield_now();
    }
    write(0);
    match mode {
        b"keep" => {
            advise(0, PARTS, WIPEONFORK);
            advise(1, PARTS - 1, KEEPONFORK);
        }
        b"refill" => {
            advise(0, PARTS, WIPEONFORK);
            let last = PARTS - 4;
            let args = [at + last * PAGE, 4 * PAGE, 3, 0x32, usize::MAX, 0];
            check(syscall(nr::MMAP, args) > 0, "mmap again");
            (last..PARTS).for_each(write);
        }
        _ => advise(0, 1, WIPEONFORK),
    }
    (1..WRITTEN).map(|k| k * GROUP).for_each(write);
    print(b"marked\n");
    yield_now();
    // SAFETY: a part of the mapping.
    let read = |i: usize| unsafe { part(i).read_volatile() };
    // Marked still, in `refill`: every part but the last four.
    let kept = if mode == b"refill" { PARTS - 4 } else { 1 };
    let held = read(0) == 1;
    for i in 1..PARTS {
        let whole = held || i >= kept;
        check(read(i) == if whole { i as u64 + 1 } else { 0 }, "a part");
    }
    print(if held { b"held\n" } else { b"wiped\n" });
    0
}

rhizo_cells::entry!(main);
