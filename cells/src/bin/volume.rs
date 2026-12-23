//! A cell with a volume at `/v` (spec `volumes`), which it waits for, in
//! one of these modes:
//!
//! - `keep`: writes 100 KiB into `/v/kept`, calls `fsync` and prints
//!   `kept`;
//! - `find`: with the volume read-only, reads `/v/kept` back, tries to open
//!   it for writing (`EROFS`), and prints `found`;
//! - `large N`: writes N MiB into `/v/large`, calls `fsync`, reads them back
//!   and prints `large ok`;
//! - `change`: as `keep` without `fsync`, prints `changed` and sleeps until
//!   it is ended;
//! - `rounds N`: N times writes a block of `/v/rounds`, calls `fsync`, reads
//!   the block back and sleeps up to 0.2 ms, printing `going` after the
//!   first; prints `rounds ok`, or `eio` once a call fails with `EIO`, and
//!   then makes sure that every call on the file does;
//! - `missing`: fills two buffers, prints `ready` and waits for a file `/go`
//!   too; then writes one buffer into `/v/missing`, calls `fsync`, reads it
//!   into the other and prints `moved`.
//!
//! Any other outcome prints what failed and exits with 1.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, nr, number, print, sleep_ns, syscall};

#[cfg(target_arch = "aarch64")]
const FSYNC: usize = 82;
#[cfg(target_arch = "x86_64")]
const FSYNC: usize = 74;

const AT_FDCWD: usize = -100isize as usize;
const O_RDWR: usize = 2;
const O_CREAT: usize = 0o100;
const EIO: isize = -5;
const EROFS: isize = -30;

const BLOCK: usize = 4096;
/// What one call moves.
const PIECE: usize = 100 << 10;

fn open(path: &core::ffi::CStr, flags: usize) -> isize {
    let path = path.as_ptr() as usize;
    syscall(nr::OPENAT, [AT_FDCWD, path, flags, 0o644, 0, 0])
}

fn made(path: &core::ffi::CStr) -> usize {
    let fd = open(path, O_RDWR | O_CREAT);
    check(fd >= 0, "open a new file");
    fd as usize
}

fn pwrite(fd: usize, data: &[u8], at: usize) -> isize {
    let from = data.as_ptr() as usize;
    syscall(nr::PWRITE64, [fd, from, data.len(), at, 0, 0])
}

fn pread(fd: usize, data: &mut [u8], at: usize) -> isize {
    let to = data.as_mut_ptr() as usize;
    syscall(nr::PREAD64, [fd, to, data.len(), at, 0, 0])
}

fn fsync(fd: usize) -> isize {
    syscall(FSYNC, [fd, 0, 0, 0, 0, 0])
}

/// The file's word at `at`.
fn word(at: usize) -> u64 {
    (at as u64 / 8).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

fn fill(data: &mut [u8], at: usize) {
    for (i, w) in data.as_chunks_mut().0.iter_mut().enumerate() {
        *w = word(at + 8 * i).to_le_bytes();
    }
}

fn filled(data: &[u8], at: usize) -> bool {
    let mut words = data.as_chunks().0.iter().enumerate();
    words.all(|(i, w)| *w == word(at + 8 * i).to_le_bytes())
}

fn write_pieces(fd: usize, pieces: usize, sync: bool) {
    let mut data = [0; PIECE];
    for at in (0..pieces).map(|i| i * PIECE) {
        fill(&mut data, at);
        check(pwrite(fd, &data, at) == PIECE as isize, "a whole write");
    }
    check(!sync || fsync(fd) == 0, "fsync");
}

fn read_pieces(fd: usize, pieces: usize) {
    let mut data = [0; PIECE];
    for at in (0..pieces).map(|i| i * PIECE) {
        check(pread(fd, &mut data, at) == PIECE as isize, "a whole read");
        check(filled(&data, at), "what was written");
    }
}

fn rounds(n: usize) {
    let fd = made(c"/v/rounds");
    let (mut data, mut back) = ([0; BLOCK], [0; BLOCK]);
    for i in 0..n {
        let at = i % 64 * BLOCK;
        fill(&mut data, at + i * 8);
        let calls = [
            pwrite(fd, &data, at) - BLOCK as isize,
            fsync(fd),
            pread(fd, &mut back, at) - BLOCK as isize,
        ];
        if calls.iter().any(|&c| c == EIO || c == EIO - BLOCK as isize) {
            check(pwrite(fd, &data, at) == EIO, "EIO from a write");
            check(fsync(fd) == EIO, "EIO from fsync");
            check(pread(fd, &mut back, at) == EIO, "EIO from a read");
            print(b"eio\n");
            return;
        }
        check(calls == [0; 3], "a round");
        check(back == data, "the block of the round");
        if i == 0 {
            print(b"going\n");
        }
        sleep_ns(i as u64 % 40 * 5_000);
    }
    print(b"rounds ok\n");
}

fn wait_for(path: &core::ffi::CStr) {
    while open(path, 0) < 0 {
        sleep_ns(100_000);
    }
}

fn missing() {
    let (mut data, mut back) = ([0; PIECE], [0; PIECE]);
    fill(&mut data, 0);
    fill(&mut back, PIECE);
    print(b"ready\n");
    wait_for(c"/go");
    let fd = made(c"/v/missing");
    check(pwrite(fd, &data, 0) == PIECE as isize, "a whole write");
    check(fsync(fd) == 0, "fsync");
    check(pread(fd, &mut back, 0) == PIECE as isize, "a whole read");
    check(filled(&back, 0), "what was written");
    print(b"moved\n");
}

fn main() -> i32 {
    let n = arg(2).map_or(0, number);
    if arg(1) == Some(b"missing") {
        missing();
        return 0;
    }
    wait_for(c"/v");
    match arg(1) {
        Some(b"keep") => {
            write_pieces(made(c"/v/kept"), 1, true);
            print(b"kept\n");
        }
        Some(b"find") => {
            let fd = open(c"/v/kept", 0);
            check(fd >= 0, "open the file kept");
            read_pieces(fd as usize, 1);
            check(open(c"/v/kept", O_RDWR) == EROFS, "EROFS");
            print(b"found\n");
        }
        Some(b"large") => {
            let pieces = (n << 20) / PIECE;
            let fd = made(c"/v/large");
            write_pieces(fd, pieces, true);
            read_pieces(fd, pieces);
            print(b"large ok\n");
        }
        Some(b"change") => {
            write_pieces(made(c"/v/kept"), 1, false);
            print(b"changed\n");
            loop {
                sleep_ns(1_000_000_000);
            }
        }
        Some(b"rounds") => rounds(n),
        _ => check(false, "a mode"),
    }
    0
}

rhizo_cells::entry!(main);
