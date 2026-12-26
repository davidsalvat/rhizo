//! Prints the file `/spill` it was given, argument 1 times over, and exits:
//! what a cell prints is any bytes at all, as much as it likes (the
//! `control` step's check that none of it leaves the output frames). With
//! `hold` as argument 2, it sleeps an hour instead of exiting; with
//! `second`, it goes on printing without pause until a second has passed.
//! Never run on Linux.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, now_ns, nr, number, print, sleep_ns, syscall};

const AT_FDCWD: usize = -100isize as usize;

static mut BUF: [u8; 64 << 10] = [0; 64 << 10];

fn main() -> i32 {
    let fd = syscall(
        nr::OPENAT,
        [AT_FDCWD, c"/spill".as_ptr() as usize, 0, 0, 0, 0],
    );
    check(fd >= 0, "open");
    // SAFETY: single-threaded program; the only reference to BUF.
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };
    let n = syscall(
        nr::READ,
        [fd as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0],
    );
    check(n > 0, "read");
    for _ in 0..arg(1).map_or(1, number) {
        print(&buf[..n as usize]);
    }
    let t0 = now_ns();
    while arg(2) == Some(b"second") && now_ns() - t0 < 1_000_000_000 {
        print(&buf[..n as usize]);
    }
    if arg(2) == Some(b"hold") {
        sleep_ns(3_600_000_000_000);
    }
    0
}

rhizo_cells::entry!(main);
