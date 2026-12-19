//! One cell of the server workload (spec `benchmarks`, design D2 of
//! `add-reference-workloads`): `worker MODE PERIOD_MS SECS`.
//!
//! It prints `ready` and sleeps: the host freezes it there as a template,
//! and each fork starts at once. From its first wake it runs one operation
//! every `PERIOD_MS` (the first after a random part of a period, so forks
//! spread out) for `SECS` seconds, then prints `ops=N` and exits with 0.
//! Its operations keep their times, one period apart from the first: one
//! that waited for a CPU moves none of the next (change `fix-density-p99`).
//! Any failed operation exits with 1. Modes:
//!
//! - `cpu`: 2,000 rounds of a xorshift generator;
//! - `file`: writes 4 KiB at the start of `work.bin` and reads them back;
//! - `ping`: sends one 64-byte message per operation on its channel
//!   endpoint `/run/rhizo/chan/peer`, checking its echo, and closes it at
//!   the end;
//! - `echo`: answers each message on `/run/rhizo/chan/peer` with the same
//!   bytes until the channel ends, without sleeping, one operation each.
//!
//! The host grants each pair, a `ping` and an `echo` worker, its channel
//! before they first run: cells share no loopback network (design D5 of
//! `add-cell-hierarchy`).
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, now_ns, nr, number, print, sleep_ns, sleep_until, syscall};

const AT_FDCWD: usize = -100isize as usize;
const O_RDWR: usize = 2;
const BLOCK: usize = 4096;

static mut BLOCK_BUF: [u8; BLOCK] = [0; BLOCK];

/// A random `u64` from the kernel.
fn random() -> u64 {
    let mut r = 0u64;
    syscall(nr::GETRANDOM, [&mut r as *mut u64 as usize, 8, 0, 0, 0, 0]);
    r
}

fn crunch(seed: u64) -> u64 {
    let mut x = seed | 1;
    for _ in 0..2_000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
    }
    x
}

fn file_op(fd: usize, round: u8) {
    // SAFETY: single-threaded program; the only reference to BLOCK_BUF.
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(BLOCK_BUF) };
    buf.fill(round);
    let n = syscall(nr::PWRITE64, [fd, buf.as_ptr() as usize, BLOCK, 0, 0, 0]);
    check(n == BLOCK as isize, "write");
    buf.fill(!round);
    let n = syscall(nr::PREAD64, [fd, buf.as_mut_ptr() as usize, BLOCK, 0, 0, 0]);
    check(
        n == BLOCK as isize && buf.iter().all(|&b| b == round),
        "read back",
    );
}

/// One message on `fd` into `buf`: its length, 0 at the end, or the error.
fn read(fd: usize, buf: &mut [u8]) -> isize {
    syscall(
        nr::READ,
        [fd, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0],
    )
}

fn write(fd: usize, buf: &[u8]) -> isize {
    syscall(nr::WRITE, [fd, buf.as_ptr() as usize, buf.len(), 0, 0, 0])
}

/// `echo`: answers each message until the channel ends; how many.
fn echo(peer: usize) -> u64 {
    let mut msg = [0u8; 64];
    let mut ops = 0;
    loop {
        match read(peer, &mut msg) {
            0 => return ops,
            64 => check(write(peer, &msg) == 64, "echo"),
            _ => check(false, "receive"),
        }
        ops += 1;
    }
}

fn main() -> i32 {
    let mode = arg(1).unwrap_or(b"cpu");
    let period = arg(2).map_or(100, number) as u64 * 1_000_000;
    let secs = arg(3).map_or(1, number) as u64;
    print(b"ready\n");
    sleep_ns(3_600_000_000_000);
    let peer = (mode == b"ping" || mode == b"echo").then(|| {
        let path = b"/run/rhizo/chan/peer\0";
        let fd = syscall(
            nr::OPENAT,
            [AT_FDCWD, path.as_ptr() as usize, O_RDWR, 0, 0, 0],
        );
        check(fd >= 0, "open the channel");
        fd as usize
    });
    if let (b"echo", Some(p)) = (mode, peer) {
        return report(echo(p));
    }
    let fd = (mode == b"file").then(|| {
        let flags = 0x2 | 0x40 | 0x200; // O_RDWR | O_CREAT | O_TRUNC
        let path = b"work.bin\0";
        let fd = syscall(
            nr::OPENAT,
            [AT_FDCWD, path.as_ptr() as usize, flags, 0o644, 0, 0],
        );
        check(fd >= 0, "open");
        fd as usize
    });
    let start = now_ns();
    let end = start + secs * 1_000_000_000;
    let mut next = start + random() % period.max(1);
    sleep_until(next);
    let (mut ops, mut seed) = (0u64, random());
    let mut msg = [0u8; 64];
    while now_ns() < end {
        match (fd, peer) {
            (Some(fd), _) => file_op(fd, ops as u8),
            (_, Some(c)) => {
                msg.fill(ops as u8);
                let mut back = [0u8; 64];
                check(write(c, &msg) == 64, "send");
                check(read(c, &mut back) == 64 && back == msg, "echo");
            }
            _ => seed = crunch(seed),
        }
        ops += 1;
        next += period;
        sleep_until(next);
    }
    if let Some(c) = peer {
        syscall(nr::CLOSE, [c, 0, 0, 0, 0, 0]);
    }
    // Keeps the computation from being optimized away.
    check(seed != 0, "crunch");
    report(ops)
}

/// Prints `ops=N` and exits with 0.
fn report(ops: u64) -> i32 {
    let mut line = *b"ops=00000000000000000000\n";
    let mut n = ops;
    for d in line[4..24].iter_mut().rev() {
        *d = b'0' + (n % 10) as u8;
        n /= 10;
    }
    print(&line);
    0
}

rhizo_cells::entry!(main);
